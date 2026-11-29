use std::path::Path;

use anyhow::Result;
use rbx_core::api::{execute_create_with_retry_policy, execute_with_retry_policy};
use reqwest::multipart;

use super::models::{DeveloperProduct, ListDeveloperProductsResponse};
use super::{icon_part, FieldUpdate, Pricing, RbxClient, WRITE_POLICY};

impl RbxClient {
    pub async fn list_all_developer_products(&self) -> Result<Vec<DeveloperProduct>> {
        let api_key = self.api_key_header()?.to_string();
        let mut all_products = Vec::new();
        let mut page_token: Option<String> = None;

        loop {
            let mut url = {
                let cloud = &self.hosts.cloud;
                cloud.join(&format!(
                    "/developer-products/v2/universes/{}/developer-products/creator?pageSize=50",
                    self.universe_id
                ))
            };
            if let Some(token) = &page_token {
                // Encoded, not pasted: the token is opaque and a `+` or `&` in
                // it would silently re-request page one for ever.
                url.push_str("&pageToken=");
                url.push_str(&rbx_core::api::encode_query_value(token));
            }

            let list: ListDeveloperProductsResponse = rbx_core::api::execute_json(|| async {
                Ok(self
                    .client
                    .get(&url)
                    .header("x-api-key", &api_key)
                    .send()
                    .await?)
            })
            .await?;

            all_products.extend(list.developer_products);

            match list.next_page_token {
                Some(token) if !token.is_empty() => page_token = Some(token),
                _ => break,
            }
        }

        Ok(all_products)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_developer_product(
        &self,
        name: &str,
        description: Option<&str>,
        price: u64,
        icon_path: Option<&Path>,
        is_for_sale: bool,
        pricing: Pricing,
    ) -> Result<DeveloperProduct> {
        let api_key = self.api_key_header()?.to_string();
        let url = {
            let cloud = &self.hosts.cloud;
            cloud.join(&format!(
                "/developer-products/v2/universes/{}/developer-products",
                self.universe_id
            ))
        };

        let icon = icon_path
            .map(|path| rbx_core::image::process_image(path, self.bleed))
            .transpose()?;

        let response = execute_create_with_retry_policy(
            || {
                let mut form = pricing.apply(
                    multipart::Form::new()
                        .text("name", name.to_string())
                        .text("description", description.unwrap_or("").to_string())
                        .text("isForSale", is_for_sale.to_string())
                        .text("price", price.to_string()),
                );
                if let Some(bytes) = &icon {
                    form = form.part("imageFile", icon_part(bytes));
                }
                self.client
                    .post(&url)
                    .header("x-api-key", &api_key)
                    .multipart(form)
            },
            &WRITE_POLICY,
        )
        .await?;

        super::parse_created("product", &response.text().await?)
    }

    /// Send the fields in `update`, and only those.
    pub async fn update_developer_product(
        &self,
        id: u64,
        update: &FieldUpdate<'_>,
    ) -> Result<DeveloperProduct> {
        let api_key = self.api_key_header()?.to_string();
        let url = {
            let cloud = &self.hosts.cloud;
            cloud.join(&format!(
                "/developer-products/v2/universes/{}/developer-products/{}",
                self.universe_id, id
            ))
        };

        let icon = update
            .icon
            .map(|path| rbx_core::image::process_image(path, self.bleed))
            .transpose()?;

        let response = execute_with_retry_policy(
            || async {
                let mut form = update.pricing.apply(multipart::Form::new());
                if let Some(name) = update.name {
                    form = form.text("name", name.to_string());
                }
                if let Some(description) = update.description {
                    form = form.text("description", description.to_string());
                }
                if let Some(price) = update.price {
                    form = form.text("price", price.to_string());
                }
                if let Some(for_sale) = update.is_for_sale {
                    form = form.text("isForSale", for_sale.to_string());
                }
                if let Some(bytes) = &icon {
                    form = form.part("imageFile", icon_part(bytes));
                }
                Ok(self
                    .client
                    .patch(&url)
                    .header("x-api-key", &api_key)
                    .multipart(form)
                    .send()
                    .await?)
            },
            &WRITE_POLICY,
        )
        .await
        .map_err(|e| {
            // Roblox checks `isForSale` against the product as it stands, and
            // refuses to take one listed in the Shop off sale. The listing has
            // no API since `storePageEnabled` went, so say where it is.
            if update.is_for_sale == Some(false) && format!("{e:#}").contains("InvalidIsForSale")
            {
                e.context(
                    "Roblox refused to take the product off sale. A product listed in the                      Shop cannot leave sale: unlist it in Creator Hub (Monetization > Shop),                      then run sync again",
                )
            } else {
                e
            }
        })?;

        let body = response.text().await?;
        if body.is_empty() {
            return self.get_developer_product(id).await;
        }

        Ok(serde_json::from_str(&body)?)
    }

    pub async fn get_developer_product(&self, id: u64) -> Result<DeveloperProduct> {
        let api_key = self.api_key_header()?.to_string();
        let url = {
            let cloud = &self.hosts.cloud;
            cloud.join(&format!(
                "/developer-products/v2/universes/{}/developer-products/{}/creator",
                self.universe_id, id
            ))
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
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::api::{Pricing, RbxClient};
    use serde_json::json;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const UNIVERSE: u64 = 66778899001;

    /// Reserved characters on purpose. The token is Roblox's to shape, and
    /// wiremock decodes the query the way the real server does, so a token
    /// pasted rather than encoded arrives as something else and this fixture
    /// stops matching. A plain `page2` would walk the loop without ever
    /// proving the encoding.
    const PAGE_TOKEN: &str = "a+b/c=d&e f";

    fn client(server: &MockServer) -> RbxClient {
        RbxClient::new(Some("test-key".into()), UNIVERSE, false).with_base_url(server.uri())
    }

    /// The page token loop, which had never run. Most catalogues fit in one
    /// page of fifty, so a broken second page only shows up on a large shop,
    /// and shows up as products silently missing from a diff.
    #[tokio::test]
    async fn listing_follows_the_page_token_until_it_runs_out() {
        let server = MockServer::start().await;
        let list_path =
            format!("/developer-products/v2/universes/{UNIVERSE}/developer-products/creator");
        Mock::given(method("GET"))
            .and(path(list_path.clone()))
            .and(header("x-api-key", "test-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "developerProducts": [{ "productId": 1, "name": "First" }],
                "nextPageToken": PAGE_TOKEN
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(list_path))
            .and(query_param("pageToken", PAGE_TOKEN))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "developerProducts": [{ "productId": 2, "name": "Second" }],
                "nextPageToken": ""
            })))
            .mount(&server)
            .await;

        let products = client(&server).list_all_developer_products().await.unwrap();

        assert_eq!(products.len(), 2);
        assert_eq!(products[1].name.as_deref(), Some("Second"));
        // `productId`, not `id`: the field is renamed on the model, and a
        // fixture using the wrong name would pass every length check while
        // every product came back with no id at all.
        assert_eq!(products[1].id, Some(2));
    }

    /// The two-step workaround went with `storePageEnabled`. What is left is
    /// to say why the refusal happens and where the Shop listing lives.
    #[tokio::test]
    async fn a_refused_off_sale_names_the_shop_listing() {
        let server = MockServer::start().await;
        Mock::given(method("PATCH"))
            .and(path(format!(
                "/developer-products/v2/universes/{UNIVERSE}/developer-products/7"
            )))
            .respond_with(ResponseTemplate::new(400).set_body_json(json!({
                "errorCode": "InvalidIsForSale",
                "errorMessage": "Invalid isForSale value."
            })))
            .mount(&server)
            .await;

        let update = crate::api::FieldUpdate {
            is_for_sale: Some(false),
            ..Default::default()
        };
        let error = client(&server)
            .update_developer_product(7, &update)
            .await
            .unwrap_err();

        let text = format!("{error:#}");
        assert!(text.contains("Monetization > Shop"), "{text}");
        assert!(text.contains("InvalidIsForSale"), "{text}");
    }

    /// `""` is how this endpoint says "no more pages", where others use `null`.
    /// Treating it as a real token fetches page one forever.
    #[tokio::test]
    async fn an_empty_page_token_ends_the_listing() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/developer-products/v2/universes/{UNIVERSE}/developer-products/creator"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "developerProducts": [{ "productId": 1, "name": "Only" }],
                "nextPageToken": ""
            })))
            .mount(&server)
            .await;

        let products = client(&server).list_all_developer_products().await.unwrap();

        assert_eq!(products.len(), 1);
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            1,
            "an empty token means stop"
        );
    }

    /// Creating a developer product is the one call in this workspace that
    /// puts something up for sale. It must go to the universe's own path, as a
    /// POST, carrying the key.
    #[tokio::test]
    async fn creating_a_product_posts_to_the_universes_own_path() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/developer-products/v2/universes/{UNIVERSE}/developer-products"
            )))
            .and(header("x-api-key", "test-key"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "productId": 99, "name": "Gems" })),
            )
            .mount(&server)
            .await;

        let created = client(&server)
            .create_developer_product("Gems", None, 100, None, true, Pricing::Untouched)
            .await
            .unwrap();
        assert_eq!(created.id, Some(99));
    }

    /// A sync creates products back to back, and Roblox answers 429 partway
    /// through a large catalogue. That refusal applied nothing, so the create
    /// is sent again rather than stopping the run.
    #[tokio::test]
    async fn a_rate_limited_create_is_sent_again() {
        let server = MockServer::start().await;
        let create_path = format!("/developer-products/v2/universes/{UNIVERSE}/developer-products");
        Mock::given(method("POST"))
            .and(path(create_path.clone()))
            .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "0"))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(create_path))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "productId": 99, "name": "Gems" })),
            )
            .mount(&server)
            .await;

        let created = client(&server)
            .create_developer_product("Gems", None, 100, None, true, Pricing::Untouched)
            .await
            .unwrap();
        assert_eq!(created.id, Some(99));
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    /// A 5xx may hide a product that was created anyway. Sending again would
    /// make a second one nobody can delete, so the error comes back instead.
    #[tokio::test]
    async fn a_create_that_fails_on_the_server_is_not_sent_again() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/developer-products/v2/universes/{UNIVERSE}/developer-products"
            )))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;

        assert!(client(&server)
            .create_developer_product("Gems", None, 100, None, true, Pricing::Untouched)
            .await
            .is_err());
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    /// A refused create must not read as a success with a missing id: the
    /// caller writes the returned id into the lockfile, and a zero there
    /// detaches the entry from the real product for good.
    #[tokio::test]
    async fn a_refused_create_is_an_error_rather_than_a_product_without_an_id() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/developer-products/v2/universes/{UNIVERSE}/developer-products"
            )))
            .respond_with(ResponseTemplate::new(403).set_body_string("no scope"))
            .mount(&server)
            .await;

        assert!(client(&server)
            .create_developer_product("Gems", None, 100, None, true, Pricing::Untouched)
            .await
            .is_err());
    }
}
