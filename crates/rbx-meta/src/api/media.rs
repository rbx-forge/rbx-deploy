//! The icon and thumbnails, in either of the two sets an experience has.
//!
//! **Its own media** (`language_code` unset) is what the Creator Hub's
//! thumbnails page shows: the start place's `icon` and `previews`, written
//! through the Assets API with the API key (see `super::place_media`), and
//! listed anonymously from `games.roblox.com`. It used to go where the
//! Creator Hub goes, `publish.roblox.com` and `develop.roblox.com` with the
//! cookie, until Roblox documented the key route in November 2026.
//!
//! **A translation** (`language_code` set) goes through the documented
//! localization API with the API key. Roblox refuses the source language
//! there, 400 "You can't update translations for source language", which is
//! why the experience's own media could never be written that way.
//!
//! The two sets do not share ids: an image id from one means nothing to the
//! other's delete or order call. `sync` keeps them apart in the lockfile.

use anyhow::{bail, Context, Result};
use rbx_core::api::{roblox_error, ApiError};
use reqwest::{header, multipart};
use serde::Deserialize;

use super::models::{IconUploadResponse, ThumbnailUploadResponse};
use super::RbxClient;

/// `GET games.roblox.com/v1/games/{id}/media`.
#[derive(Debug, Deserialize)]
struct OwnMediaList {
    #[serde(default)]
    data: Vec<OwnMediaItem>,
}

/// `imageId`, not `id`: measured on 2026-11-30, `id` is the media item's own
/// number and `imageId` the image asset, which is what the lockfile records
/// and the place's `previews` name. A video has no `imageId`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnMediaItem {
    #[serde(default)]
    image_id: Option<u64>,
}

/// `GET gameinternationalization.roblox.com/v1/game-thumbnails/games/{id}/images`.
#[derive(Debug, Deserialize)]
struct TranslatedThumbnails {
    #[serde(default)]
    data: Vec<TranslatedLanguage>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranslatedLanguage {
    language_code: String,
    #[serde(default)]
    media_assets: Vec<TranslatedAsset>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranslatedAsset {
    /// A string in the reply, like the upload's.
    media_asset_id: String,
    #[serde(default)]
    media_asset_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SourceLanguage {
    language_code: String,
}

#[derive(Debug, Deserialize)]
struct ThumbnailServiceResponse<T> {
    data: Vec<T>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct IconEntry {
    target_id: u64,
    image_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThumbnailGroup {
    thumbnails: Vec<ThumbnailEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThumbnailEntry {
    target_id: u64,
    image_url: Option<String>,
}

/// Said by the translation-only calls when asked about the experience's own
/// set, which `sync` writes as one list instead.
const OWN_THUMBNAILS_ARE_A_LIST: &str = "the experience's own thumbnails are the start place's \
     `previews`, written as one list with `set_place_previews`, not one image at a time";

/// Pair of (target_id, image_url) returned by the public thumbnails service.
pub struct RemoteMedia {
    pub target_id: u64,
    pub image_url: String,
}

impl RbxClient {
    /// The experience's source language, e.g. `en`. Public.
    pub async fn source_language(&self) -> Result<String> {
        let intl = &self.intl;
        let url = intl.join(&format!("/v1/source-language/games/{}", self.universe_id));
        let parsed: SourceLanguage = self
            .execute_json(|| {
                let request = self.client.get(&url);
                async move { request.send().await.map_err(Into::into) }
            })
            .await
            .context("reading the experience's source language")?;
        Ok(parsed.language_code)
    }

    /// The ids of the thumbnails Roblox holds in the set this client writes,
    /// in display order. Public reads for both sets.
    pub async fn remote_thumbnail_ids(&self) -> Result<Vec<u64>> {
        match &self.language_code {
            None => {
                let games = &self.games;
                let url = games.join(&format!("/v1/games/{}/media", self.universe_id));
                let parsed: OwnMediaList = self
                    .execute_json(|| {
                        let request = self.client.get(&url);
                        async move { request.send().await.map_err(Into::into) }
                    })
                    .await
                    .context("listing the experience's own thumbnails")?;
                Ok(parsed
                    .data
                    .into_iter()
                    .filter_map(|item| item.image_id)
                    .collect())
            }
            Some(code) => Ok(self
                .translated_thumbnails(code)
                .await?
                .into_iter()
                .filter_map(|asset| asset.media_asset_id.parse().ok())
                .collect()),
        }
    }

    async fn translated_thumbnails(&self, code: &str) -> Result<Vec<TranslatedAsset>> {
        let intl = &self.intl;
        let url = intl.join(&format!(
            "/v1/game-thumbnails/games/{}/images",
            self.universe_id
        ));
        let parsed: TranslatedThumbnails = self
            .execute_json(|| {
                let request = self.client.get(&url);
                async move { request.send().await.map_err(Into::into) }
            })
            .await
            .context("listing the translated thumbnails")?;
        Ok(parsed
            .data
            .into_iter()
            .find(|language| language.language_code.eq_ignore_ascii_case(code))
            .map(|language| language.media_assets)
            .unwrap_or_default())
    }

    /// Upload (or replace) the icon of the set this client writes.
    ///
    /// The experience's own icon is the start place's: the image is uploaded
    /// as an asset of the experience's owner, then set as the place's icon.
    pub async fn upload_icon(&self, png_bytes: Vec<u8>) -> Result<IconUploadResponse> {
        let Some(code) = &self.language_code else {
            let creator = self.image_creator().await?;
            let image_id = self
                .upload_image_asset(&png_bytes, &creator, "Experience icon")
                .await
                .context("uploading the experience's icon")?;
            self.set_place_icon(image_id).await?;
            return Ok(IconUploadResponse {
                image_id: Some(image_id),
                language_code: None,
            });
        };
        let api_key = self.api_key_header()?.to_string();
        let url = self.api_url(&format!(
            "/legacy-game-internationalization/v1/game-icon/games/{}/language-codes/{}",
            self.universe_id, code
        ));

        let part = multipart::Part::bytes(png_bytes)
            .file_name("icon.png")
            .mime_str("image/png")?;
        let form = multipart::Form::new().part("request.files", part);

        let response = self
            .client
            .post(&url)
            .header("x-api-key", &api_key)
            .multipart(form)
            .send()
            .await?;

        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(anyhow::Error::from(ApiError::new(status, body))
                .context("uploading the universe icon"));
        }

        let parsed: IconUploadResponse =
            serde_json::from_str(&body).unwrap_or(IconUploadResponse {
                image_id: None,
                language_code: None,
            });
        Ok(parsed)
    }

    /// Upload a thumbnail to a translation. Roblox appends to that language's
    /// list. The experience's own thumbnails are one list on the start place,
    /// written whole: see `RbxClient::set_place_previews`.
    ///
    /// Returns the new image's id, and fails when there is none to return. An
    /// upload the lockfile cannot record is not a success: the next sync would
    /// not recognise the image, upload it again, and Roblox would keep both.
    pub async fn upload_thumbnail(&self, png_bytes: Vec<u8>) -> Result<u64> {
        let body = match &self.language_code {
            None => bail!(OWN_THUMBNAILS_ARE_A_LIST),
            Some(code) => {
                let api_key = self.api_key_header()?.to_string();
                let url = self.api_url(&format!(
                    "/legacy-game-internationalization/v1/game-thumbnails/games/{}/language-codes/{}/image",
                    self.universe_id, code
                ));

                let part = multipart::Part::bytes(png_bytes)
                    .file_name("thumbnail.png")
                    .mime_str("image/png")?;
                let form = multipart::Form::new().part("gameThumbnailRequest.files", part);

                let response = self
                    .client
                    .post(&url)
                    .header("x-api-key", &api_key)
                    .multipart(form)
                    .send()
                    .await?;

                let status = response.status();
                let body = response.text().await?;
                if !status.is_success() {
                    return Err(anyhow::Error::from(ApiError::new(status, body))
                        .context("uploading a thumbnail"));
                }
                body
            }
        };

        // The image is on Roblox by now, whatever happens below, so both errors
        // say so and point at the command that records what Roblox has.
        let parsed: ThumbnailUploadResponse = serde_json::from_str(&body).with_context(|| {
            format!(
                "the thumbnail was uploaded, but Roblox's reply could not be read, so it is not \
                 recorded in the lockfile. Run `rbx meta pull` before the next sync, or it will \
                 upload the image again. Reply: {body}"
            )
        })?;
        match parsed.image_id {
            Some(id) => Ok(id),
            None => bail!(
                "the thumbnail was uploaded, but Roblox's reply carries no media asset id, so it \
                 is not recorded in the lockfile. Run `rbx meta pull` before the next sync, or \
                 it will upload the image again. Reply: {body}"
            ),
        }
    }

    /// Delete a thumbnail of a translation, by its id.
    pub async fn delete_thumbnail(&self, image_id: u64) -> Result<()> {
        let Some(code) = &self.language_code else {
            bail!(OWN_THUMBNAILS_ARE_A_LIST);
        };
        let api_key = self.api_key_header()?.to_string();
        let url = self.api_url(&format!(
            "/legacy-game-internationalization/v1/game-thumbnails/games/{}/language-codes/{}/images/{}",
            self.universe_id, code, image_id
        ));

        let response = self
            .client
            .delete(&url)
            .header("x-api-key", &api_key)
            .send()
            .await?;

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(
                anyhow::Error::from(ApiError::new(status, body)).context("deleting a thumbnail")
            );
        }
        Ok(())
    }

    /// Fetch the current icon URL via the public thumbnails service.
    /// Returns `None` if the universe has no icon.
    pub async fn fetch_icon(&self) -> Result<Option<RemoteMedia>> {
        let url = format!(
            "https://thumbnails.roblox.com/v1/games/icons?universeIds={}&size=512x512&format=Png&isCircular=false",
            self.universe_id
        );
        let mut req = self.client.get(&url);
        if let Some(c) = &self.cookie {
            req = req.header(header::COOKIE, rbx_core::session::cookie_header(c));
        }
        let response = req.send().await?;
        rbx_core::cookie::observe(&response);
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(roblox_error(status, &body).context("reading from the thumbnails service"));
        }
        let parsed: ThumbnailServiceResponse<IconEntry> = serde_json::from_str(&body)
            .map_err(|e| anyhow::anyhow!("Failed to parse icon response: {}\nBody: {}", e, body))?;
        Ok(parsed.data.into_iter().next().and_then(|e| {
            e.image_url.map(|url| RemoteMedia {
                target_id: e.target_id,
                image_url: url,
            })
        }))
    }

    /// Fetch the universe's thumbnail URLs (in display order) via the public thumbnails service.
    ///
    /// Reads the set this client writes, so that `pull` and `sync` agree on
    /// which images the lockfile's ids belong to. Before 0.10.1 `pull` read
    /// the experience's own thumbnails here while `sync` wrote a translation,
    /// and each recorded ids the other could not act on.
    pub async fn fetch_thumbnails(&self) -> Result<Vec<RemoteMedia>> {
        if let Some(code) = &self.language_code {
            return Ok(self
                .translated_thumbnails(code)
                .await?
                .into_iter()
                .filter_map(|asset| {
                    Some(RemoteMedia {
                        target_id: asset.media_asset_id.parse().ok()?,
                        image_url: asset.media_asset_url?,
                    })
                })
                .collect());
        }
        let url = format!(
            "https://thumbnails.roblox.com/v1/games/multiget/thumbnails?universeIds={}&size=768x432&format=Png&countPerUniverse=10",
            self.universe_id
        );
        let mut req = self.client.get(&url);
        if let Some(c) = &self.cookie {
            req = req.header(header::COOKIE, rbx_core::session::cookie_header(c));
        }
        let response = req.send().await?;
        rbx_core::cookie::observe(&response);
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(roblox_error(status, &body).context("reading from the thumbnails service"));
        }
        let parsed: ThumbnailServiceResponse<ThumbnailGroup> = serde_json::from_str(&body)
            .map_err(|e| {
                anyhow::anyhow!("Failed to parse thumbnails response: {}\nBody: {}", e, body)
            })?;
        let Some(group) = parsed.data.into_iter().next() else {
            return Ok(Vec::new());
        };
        Ok(group
            .thumbnails
            .into_iter()
            .filter_map(|t| {
                t.image_url.map(|url| RemoteMedia {
                    target_id: t.target_id,
                    image_url: url,
                })
            })
            .collect())
    }

    /// Download raw bytes from a Roblox CDN URL.
    ///
    /// Sent with no credential and through every redirect, to another host
    /// included, which the shared client would stop at. An error names the
    /// URL's host and nothing else of it: a CDN URL can be signed, a working
    /// download link in whatever log it lands in.
    pub async fn download_bytes(&self, url: &str) -> Result<Vec<u8>> {
        let host = reqwest::Url::parse(url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| "the CDN".to_string());
        let response = rbx_core::api::get_without_credentials(url)
            .await
            .with_context(|| format!("downloading from {host}"))?;
        let status = response.status();
        if !status.is_success() {
            bail!("Failed to download from {host}: {status}");
        }
        let bytes = response
            .bytes()
            .await
            // reqwest names the URL in its error otherwise.
            .map_err(reqwest::Error::without_url)
            .with_context(|| format!("downloading from {host}"))?;
        Ok(bytes.to_vec())
    }

    /// Reorder a translation's thumbnails. `image_ids` is the desired final
    /// order.
    pub async fn reorder_thumbnails(&self, image_ids: &[u64]) -> Result<()> {
        let Some(code) = &self.language_code else {
            bail!(OWN_THUMBNAILS_ARE_A_LIST);
        };
        let api_key = self.api_key_header()?.to_string();
        let url = self.api_url(&format!(
            "/legacy-game-internationalization/v1/game-thumbnails/games/{}/language-codes/{}/images/order",
            self.universe_id, code
        ));

        let body = serde_json::json!({ "mediaAssetIds": image_ids });

        let response = self
            .client
            .post(&url)
            .header("x-api-key", &api_key)
            .json(&body)
            .send()
            .await?;

        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(
                anyhow::Error::from(ApiError::new(status, body)).context("reordering thumbnails")
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use crate::api::RbxClient;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const UNIVERSE: u64 = 66778899001;

    fn client(server: &MockServer) -> RbxClient {
        RbxClient::new(
            Some("test-key".into()),
            None,
            UNIVERSE,
            1,
            false,
            Some("en_us".into()),
        )
        .with_base_url(server.uri())
    }

    async fn mount_upload(server: &MockServer, reply: serde_json::Value) {
        Mock::given(method("POST"))
            .and(path(format!(
                "/legacy-game-internationalization/v1/game-thumbnails/games/{UNIVERSE}/language-codes/en_us/image"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(reply))
            .mount(server)
            .await;
    }

    /// The shape the document gives, `{mediaAssetId: string}`. Read as a
    /// number, this parsed to nothing and every sync re-uploaded every image.
    #[tokio::test]
    async fn the_media_asset_id_is_read_from_a_string() {
        let server = MockServer::start().await;
        mount_upload(&server, json!({ "mediaAssetId": "18234567890" })).await;

        let id = client(&server)
            .upload_thumbnail(vec![1, 2, 3])
            .await
            .unwrap();
        assert_eq!(id, 18234567890);
    }

    #[tokio::test]
    async fn a_numeric_media_asset_id_is_read_too() {
        let server = MockServer::start().await;
        mount_upload(&server, json!({ "mediaAssetId": 18234567890u64 })).await;

        let id = client(&server)
            .upload_thumbnail(vec![1, 2, 3])
            .await
            .unwrap();
        assert_eq!(id, 18234567890);
    }

    /// A success with no id is an error, not an entry recorded without one.
    /// The error has to say the image is already on Roblox, since that is
    /// what decides what to do next.
    #[tokio::test]
    async fn an_upload_with_no_id_in_the_reply_is_an_error() {
        let server = MockServer::start().await;
        mount_upload(&server, json!({})).await;

        let err = client(&server)
            .upload_thumbnail(vec![1, 2, 3])
            .await
            .unwrap_err();
        let message = format!("{err:#}");
        assert!(message.contains("was uploaded"), "{message}");
        assert!(message.contains("rbx meta pull"), "{message}");
    }

    /// What a signed CDN URL carries, and what no error may print.
    const SIGNATURE: &str = "signature=aaaaBBBBccccDDDD";

    /// The CDN can redirect to another host. The shared client stops there,
    /// so the download has to follow it on its own, and with no key.
    #[tokio::test]
    async fn a_download_follows_the_cdn_to_another_host() {
        let cdn = MockServer::start().await;
        let elsewhere = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/image"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/blob?{SIGNATURE}", elsewhere.uri())),
            )
            .mount(&cdn)
            .await;
        Mock::given(method("GET"))
            .and(path("/blob"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1, 2, 3]))
            .mount(&elsewhere)
            .await;

        let bytes = client(&cdn)
            .download_bytes(&format!("{}/image?{SIGNATURE}", cdn.uri()))
            .await
            .unwrap();

        assert_eq!(bytes, vec![1, 2, 3]);
        let reached = elsewhere.received_requests().await.unwrap();
        assert!(reached.iter().all(|r| r.headers.get("x-api-key").is_none()));
    }

    /// A refusal from the CDN names its host and status, not the URL.
    #[tokio::test]
    async fn a_refused_download_does_not_print_the_signed_url() {
        let cdn = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&cdn)
            .await;

        let err = client(&cdn)
            .download_bytes(&format!("{}/secret-blob?{SIGNATURE}", cdn.uri()))
            .await
            .unwrap_err();

        let shown = format!("{err:#}");
        assert!(shown.contains("127.0.0.1"), "{shown}");
        assert!(shown.contains("403"), "{shown}");
        assert!(!shown.contains(SIGNATURE), "{shown}");
        assert!(!shown.contains("secret-blob"), "{shown}");
    }

    /// The same for a download that never got an answer.
    #[tokio::test]
    async fn a_failed_download_does_not_print_the_signed_url() {
        let server = MockServer::start().await;
        let err = client(&server)
            .download_bytes(&format!("http://127.0.0.1:1/secret-blob?{SIGNATURE}"))
            .await
            .unwrap_err();

        let shown = format!("{err:#}");
        assert!(!shown.contains(SIGNATURE), "{shown}");
        assert!(!shown.contains("secret-blob"), "{shown}");
    }
}

/// The experience's own media: the Creator Hub's routes, each mocked on its own
/// host so a request sent to the wrong one fails rather than being answered.
#[cfg(test)]
mod own_media_tests {
    #![allow(clippy::unwrap_used)]

    use crate::api::RbxClient;
    use serde_json::json;
    use wiremock::matchers::{body_string_contains, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const UNIVERSE: u64 = 66778899001;

    struct Hosts {
        api: MockServer,
        games: MockServer,
        intl: MockServer,
    }

    async fn hosts() -> Hosts {
        Hosts {
            api: MockServer::start().await,
            games: MockServer::start().await,
            intl: MockServer::start().await,
        }
    }

    const PLACE: u64 = 1234567890;

    fn client(h: &Hosts, key: Option<&str>, language: Option<&str>) -> RbxClient {
        RbxClient::new(
            key.map(Into::into),
            None,
            UNIVERSE,
            PLACE,
            false,
            language.map(Into::into),
        )
        .with_base_url(h.api.uri())
        .with_media_hosts(h.games.uri(), h.intl.uri())
    }

    /// The own icon is the start place's: the owner is read from the
    /// universe, the image uploaded as that owner's asset, and the place
    /// pointed at it. With the key, and no cookie anywhere.
    #[tokio::test]
    async fn the_own_icon_is_uploaded_and_set_with_the_key() {
        let h = hosts().await;
        Mock::given(method("GET"))
            .and(path(format!("/cloud/v2/universes/{UNIVERSE}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "group": "groups/42" })))
            .mount(&h.api)
            .await;
        Mock::given(method("POST"))
            .and(path("/assets/v1/assets"))
            .and(header("x-api-key", "test-key"))
            .and(body_string_contains("\"groupId\":\"42\""))
            .and(body_string_contains("name=\"fileContent\""))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "path": "operations/up", "done": true,
                "response": { "assetId": "777", "moderationResult": { "moderationState": "Reviewing" } }
            })))
            .expect(1)
            .mount(&h.api)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("/assets/v1/assets/{PLACE}")))
            .and(query_param("updateMask", "icon"))
            .and(body_string_contains("\"icon\":\"assets/777\""))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "path": "operations/icon", "done": false
            })))
            .expect(1)
            .mount(&h.api)
            .await;
        Mock::given(method("GET"))
            .and(path("/assets/v1/operations/icon"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "path": "operations/icon", "done": true, "response": {}
            })))
            .expect(1)
            .mount(&h.api)
            .await;

        let uploaded = client(&h, Some("test-key"), None)
            .upload_icon(vec![1, 2, 3])
            .await
            .unwrap();
        assert_eq!(uploaded.image_id, Some(777));
    }

    /// Without a key the own set cannot be written, and nothing is sent.
    #[tokio::test]
    async fn the_own_set_needs_the_key() {
        let h = hosts().await;
        let err = client(&h, None, None)
            .upload_icon(vec![1])
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains("api-key"), "{err:#}");
        assert!(h.api.received_requests().await.unwrap().is_empty());
    }

    /// The translation routes are not a back door to the own set: it is one
    /// list on the place, written whole.
    #[tokio::test]
    async fn the_per_image_calls_refuse_the_own_set() {
        let h = hosts().await;
        let c = client(&h, Some("test-key"), None);
        assert!(c.upload_thumbnail(vec![1]).await.is_err());
        assert!(c.delete_thumbnail(1).await.is_err());
        assert!(c.reorder_thumbnails(&[1]).await.is_err());
        assert!(h.api.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn each_set_lists_its_own_thumbnails() {
        let h = hosts().await;
        Mock::given(method("GET"))
            .and(path(format!("/v1/games/{UNIVERSE}/media")))
            .respond_with(
                // `id` is the media item; `imageId` the image asset, and a
                // video has none.
                ResponseTemplate::new(200).set_body_json(json!({ "data": [
                    { "id": 91, "imageId": 1 },
                    { "id": 92, "imageId": 2 },
                    { "id": 93, "imageId": null, "assetType": "YouTubeVideo" }
                ]})),
            )
            .mount(&h.games)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/v1/game-thumbnails/games/{UNIVERSE}/images")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "data": [
                { "languageCode": "en", "mediaAssets": [] },
                { "languageCode": "en_us", "mediaAssets": [
                    { "mediaAssetId": "7", "state": "Approved", "mediaAssetUrl": "https://example.invalid/7" }
                ]},
            ]})))
            .mount(&h.intl)
            .await;

        assert_eq!(
            client(&h, None, None).remote_thumbnail_ids().await.unwrap(),
            vec![1, 2]
        );
        assert_eq!(
            client(&h, None, Some("en_us"))
                .remote_thumbnail_ids()
                .await
                .unwrap(),
            vec![7]
        );
    }

    #[tokio::test]
    async fn the_source_language_is_read_anonymously() {
        let h = hosts().await;
        Mock::given(method("GET"))
            .and(path(format!("/v1/source-language/games/{UNIVERSE}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "name": "English", "nativeName": "English", "languageCode": "en"
            })))
            .expect(1)
            .mount(&h.intl)
            .await;

        assert_eq!(
            client(&h, None, None).source_language().await.unwrap(),
            "en"
        );
    }
}
