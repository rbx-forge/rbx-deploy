use std::path::Path;

use anyhow::Result;
use rbx_core::api::{execute_create_with_retry_policy, execute_with_retry_policy, needs_scope};
use reqwest::multipart;

use super::models::{Badge, BadgeIconResponse, ListBadgesResponse};
use super::{icon_part, RbxClient, WRITE_POLICY};

impl RbxClient {
    /// Every badge of the universe, disabled ones included.
    ///
    /// Sent with the key, which needs `badge:read`: since December 2026 Roblox
    /// refuses a key without it, `legacy-badge:manage` included, with a 403.
    /// Measured on a private universe on 2026-12-09, the keyed listing also
    /// returns disabled badges, with `enabled: false`; without a key the same
    /// listing leaves them out.
    pub async fn list_all_badges(&self, universe_id: u64) -> Result<Vec<Badge>> {
        let api_key = self.api_key_header()?.to_string();
        let mut all_badges = Vec::new();
        let mut cursor: Option<String> = None;

        loop {
            let mut url = {
                let badges = &self.hosts.badges;
                badges.join(&format!(
                    "/v1/universes/{}/badges?limit=100&sortOrder=Asc",
                    universe_id
                ))
            };
            if let Some(c) = &cursor {
                // Encoded, not pasted: the cursor is an opaque token and a `+`
                // or `&` in it would silently re-request page one for ever.
                url.push_str("&cursor=");
                url.push_str(&rbx_core::api::encode_query_value(c));
            }

            let list: ListBadgesResponse = rbx_core::api::execute_json(|| async {
                Ok(self
                    .client
                    .get(&url)
                    .header("x-api-key", &api_key)
                    .send()
                    .await?)
            })
            .await
            .map_err(|e| needs_scope(e, "badge:read", "the badge listing"))?;

            if let Some(data) = list.data {
                all_badges.extend(data);
            }

            match list.next_page_cursor {
                Some(c) if !c.is_empty() => cursor = Some(c),
                _ => break,
            }
        }

        Ok(all_badges)
    }

    /// How many badges the universe can still create for free.
    ///
    /// The body is a bare integer. Sent with the key and `badge:read`, which
    /// the listing already needs: the document stopped describing this route
    /// as anonymous in December 2026, and a key without the scope is refused.
    pub async fn free_badge_quota(&self, universe_id: u64) -> Result<u64> {
        let api_key = self.api_key_header()?.to_string();
        let url = {
            let badges = &self.hosts.badges;
            badges.join(&format!("/v1/universes/{}/free-badges-quota", universe_id))
        };

        rbx_core::api::execute_json(|| async {
            Ok(self
                .client
                .get(&url)
                .header("x-api-key", &api_key)
                .send()
                .await?)
        })
        .await
        .map_err(|e| needs_scope(e, "badge:read", "the free badge quota"))
    }

    /// One badge by id, sent without a key.
    ///
    /// Only reached for a locked badge the keyed listing left out. A key is
    /// worse than none here: this route refuses `badge:read` narrowed to a
    /// universe ("Scope must be configured to allow all resources"), and
    /// widening the key to every universe for this one fallback is not worth
    /// it. Without a key it answered 200 for a disabled badge of a private
    /// universe on 2026-12-09, and the document still describes it as
    /// anonymous, which the spec drift check watches.
    pub async fn get_badge(&self, badge_id: u64) -> Result<Badge> {
        let url = self.hosts.badges.join(&format!("/v1/badges/{}", badge_id));

        rbx_core::api::execute_json(|| async { Ok(self.client.get(&url).send().await?) }).await
    }

    pub async fn create_badge(
        &self,
        name: &str,
        description: Option<&str>,
        icon_path: Option<&Path>,
        payment_source: u32,
        expected_cost: u64,
    ) -> Result<Badge> {
        let api_key = self.api_key_header()?.to_string();
        let url = {
            let cloud = &self.hosts.cloud;
            cloud.join(&format!(
                "/legacy-badges/v1/universes/{}/badges",
                self.universe_id
            ))
        };

        let icon = icon_path
            .map(|path| rbx_core::image::process_image(path, self.bleed))
            .transpose()?;

        // Create-only resend: a badge past the free quota costs Robux, and a
        // second one after a lost answer would be paid for twice.
        let response = execute_create_with_retry_policy(
            || {
                let mut form = multipart::Form::new()
                    .text("name", name.to_string())
                    .text("description", description.unwrap_or("").to_string())
                    .text("paymentSourceType", payment_source.to_string())
                    .text("expectedCost", expected_cost.to_string())
                    .text("isActive", "true".to_string());
                if let Some(bytes) = &icon {
                    form = form.part("files", icon_part(bytes));
                }
                self.client
                    .post(&url)
                    .header("x-api-key", &api_key)
                    .multipart(form)
            },
            &WRITE_POLICY,
        )
        .await?;

        super::parse_created("badge", &response.text().await?)
    }

    pub async fn update_badge(
        &self,
        badge_id: u64,
        name: &str,
        description: Option<&str>,
        enabled: bool,
    ) -> Result<Badge> {
        let api_key = self.api_key_header()?.to_string();
        let url = {
            let cloud = &self.hosts.cloud;
            cloud.join(&format!("/legacy-badges/v1/badges/{}", badge_id))
        };

        let body = serde_json::json!({
            "name": name,
            "description": description.unwrap_or(""),
            "enabled": enabled,
        });

        let response = execute_with_retry_policy(
            || async {
                Ok(self
                    .client
                    .patch(&url)
                    .header("x-api-key", &api_key)
                    .json(&body)
                    .send()
                    .await?)
            },
            &WRITE_POLICY,
        )
        .await?;

        Ok(serde_json::from_str(&response.text().await?)?)
    }

    pub async fn update_badge_icon(
        &self,
        badge_id: u64,
        icon_path: &Path,
    ) -> Result<BadgeIconResponse> {
        let api_key = self.api_key_header()?.to_string();
        let url = {
            let cloud = &self.hosts.cloud;
            cloud.join(&format!("/legacy-publish/v1/badges/{}/icon", badge_id))
        };

        let bytes = rbx_core::image::process_image(icon_path, self.bleed)?;

        // Replacing an icon twice leaves the same icon: the full retry is safe.
        let response = execute_with_retry_policy(
            || async {
                let form = multipart::Form::new().part("Files", icon_part(&bytes));
                Ok(self
                    .client
                    .post(&url)
                    .header("x-api-key", &api_key)
                    .multipart(form)
                    .send()
                    .await?)
            },
            &WRITE_POLICY,
        )
        .await?;

        Ok(serde_json::from_str(&response.text().await?)?)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::api::RbxClient;
    use serde_json::json;
    use wiremock::matchers::{header_exists, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const UNIVERSE: u64 = 66778899001;

    /// A cursor is an opaque token. Roblox returns base64url today, but the
    /// value is theirs to change, and one pasted raw into the query string is
    /// re-parsed by the server as something else: `a+b` decodes to `a b`, and
    /// everything after an `&` becomes a separate parameter. Both ask for
    /// page one again, so the listing loops on the first page for ever rather
    /// than erroring.
    #[tokio::test]
    async fn a_cursor_with_reserved_characters_reaches_the_server_intact() {
        const CURSOR: &str = "a+b/c=d&e f";
        let server = MockServer::start().await;
        let list_path = format!("/v1/universes/{UNIVERSE}/badges");

        Mock::given(method("GET"))
            .and(path(list_path.clone()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{ "id": 1, "name": "First" }],
                "nextPageCursor": CURSOR
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(list_path))
            .and(query_param("cursor", CURSOR))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{ "id": 2, "name": "Second" }],
                "nextPageCursor": ""
            })))
            .mount(&server)
            .await;

        let badges = RbxClient::new(Some("test-key".into()), UNIVERSE, false)
            .with_base_url(server.uri())
            .list_all_badges(UNIVERSE)
            .await
            .unwrap();

        assert_eq!(badges.len(), 2);
        assert_eq!(badges[1].name.as_deref(), Some("Second"));
    }

    /// Roblox answers a key without `badge:read` with a bare "Scope not
    /// authorized.", which names no scope. The error has to name it.
    #[tokio::test]
    async fn a_refused_listing_names_badge_read() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/v1/universes/{UNIVERSE}/badges")))
            .respond_with(ResponseTemplate::new(403).set_body_json(json!({
                "errors": [{ "code": 0, "message": "Scope not authorized." }]
            })))
            .mount(&server)
            .await;

        let error = RbxClient::new(Some("test-key".into()), UNIVERSE, false)
            .with_base_url(server.uri())
            .list_all_badges(UNIVERSE)
            .await
            .unwrap_err();

        assert!(format!("{error:#}").contains("`badge:read`"), "{error:#}");
    }

    /// The read by id refuses a `badge:read` narrowed to a universe, and
    /// answers without a key: a key on this request turns a working read
    /// into a 403.
    #[tokio::test]
    async fn a_badge_read_by_id_sends_no_key() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/badges/42"))
            .and(header_exists("x-api-key"))
            .respond_with(ResponseTemplate::new(403).set_body_json(json!({
                "errors": [{ "code": 0, "message": "Scope must be configured to allow all resources." }]
            })))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/badges/42"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "id": 42, "name": "Old", "enabled": false })),
            )
            .mount(&server)
            .await;

        let badge = RbxClient::new(Some("test-key".into()), UNIVERSE, false)
            .with_base_url(server.uri())
            .get_badge(42)
            .await
            .unwrap();

        assert_eq!(badge.enabled, Some(false));
    }
}
