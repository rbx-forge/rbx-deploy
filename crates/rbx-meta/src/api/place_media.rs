//! The experience's own icon and thumbnails, through the Assets API with the
//! API key.
//!
//! Both are fields of the start place's asset: `icon` is one image asset path,
//! `previews` the ordered list of them the experience page shows. An image is
//! uploaded first as an asset of its own (`Assets_CreateAsset`), then named by
//! a `PATCH /assets/v1/assets/{placeId}` with `updateMask=icon` or
//! `previews`. The key needs `asset:read` and `asset:write`.
//!
//! Measured on a test place on 2026-11-30, with a key holding both scopes on a
//! group-owned experience: the upload answered an operation that was done on
//! the first poll, with the image still in moderation (`Reviewing`); both
//! PATCHes answered an operation too, and a read straight after showed the new
//! value. The image asset id is the id the public thumbnail service reports as
//! `targetId`, and `games.roblox.com` as `imageId`, so the ids `pull` records
//! are the ids written here.
//!
//! An uploaded image cannot be deleted. Taking a thumbnail off the list leaves
//! the image in the owner's inventory, which is also what the Creator Hub does.

use std::time::Duration;

use anyhow::{bail, Context, Result};
use rbx_core::api::{needs_scope, ApiError};
use reqwest::multipart;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::RbxClient;

/// Operations finished on the first poll when measured. Thirty seconds
/// separates a slow one from one that is not coming.
const OPERATION_POLLS: usize = 30;
#[cfg(not(test))]
const POLL_INTERVAL: Duration = Duration::from_secs(1);
#[cfg(test)]
const POLL_INTERVAL: Duration = Duration::from_millis(5);

/// One entry of a place's `previews`: an image (or video) asset path, and its
/// alt text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub asset: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
}

impl Preview {
    pub fn image(id: u64) -> Self {
        Self {
            asset: asset_path(id),
            alt_text: None,
        }
    }

    /// The asset id in `assets/<id>`, if that is the shape.
    pub fn asset_id(&self) -> Option<u64> {
        self.asset.strip_prefix("assets/")?.parse().ok()
    }
}

fn asset_path(id: u64) -> String {
    format!("assets/{id}")
}

/// An image Roblox has made from an upload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UploadedImage {
    pub id: u64,
    /// Still in moderation (`Reviewing`), as every upload measured so far
    /// was: it can be set now, and players see it once Roblox approves it.
    pub in_review: bool,
}

/// Who an uploaded image belongs to. The experience's owner, so that the
/// place may name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageCreator {
    User(String),
    Group(String),
}

#[derive(Debug, Deserialize)]
struct Operation {
    #[serde(default)]
    path: Option<String>,
    /// The bare id. The spec made it required on 2026-12-05 and `path`
    /// nullable, so it is read when `path` is missing.
    #[serde(default, rename = "operationId")]
    operation_id: Option<String>,
    #[serde(default)]
    done: bool,
    #[serde(default)]
    response: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Debug, Deserialize)]
struct PlacePreviews {
    #[serde(default)]
    previews: Vec<Preview>,
}

impl RbxClient {
    /// The experience's owner, who the uploaded images belong to, after
    /// checking that this client's place is the start place.
    ///
    /// The experience's own icon and thumbnails are the start place's. Written
    /// to another place, they land on that place's asset and the experience
    /// page never shows them, so this refuses before anything is uploaded.
    pub async fn own_media_owner(&self) -> Result<ImageCreator> {
        let universe = self
            .get_universe()
            .await
            .context("reading the experience's owner, who the uploaded images belong to")?;
        let root = universe
            .root_place
            .as_deref()
            .and_then(|p| p.rsplit('/').next())
            .and_then(|id| id.parse::<u64>().ok());
        match root {
            Some(root) if root != self.place_id => bail!(
                "place {} is not the start place of universe {} (that is {root}). The \
                 experience's icon and thumbnails are the start place's: set the env's \
                 place_id to {root}, or nothing written there shows on the experience page.",
                self.place_id,
                self.universe_id
            ),
            Some(_) => {}
            None => bail!(
                "universe {} did not name its start place, so the icon and thumbnails cannot be \
                 checked to go to it; nothing was uploaded",
                self.universe_id
            ),
        }
        if let Some(id) = universe
            .group
            .as_deref()
            .and_then(|g| g.strip_prefix("groups/"))
        {
            return Ok(ImageCreator::Group(id.to_string()));
        }
        if let Some(id) = universe
            .user
            .as_deref()
            .and_then(|u| u.strip_prefix("users/"))
        {
            return Ok(ImageCreator::User(id.to_string()));
        }
        bail!(
            "the universe names no owner (neither `user` nor `group`), so the images cannot be \
             uploaded on its behalf"
        )
    }

    /// Upload a PNG as an image asset of `creator`, and return it once Roblox
    /// has made it.
    pub async fn upload_image_asset(
        &self,
        png: &[u8],
        creator: &ImageCreator,
        display_name: &str,
    ) -> Result<UploadedImage> {
        let api_key = self.api_key_header()?.to_string();
        let url = self.api_url("/assets/v1/assets");
        let creator = match creator {
            ImageCreator::User(id) => serde_json::json!({ "userId": id }),
            ImageCreator::Group(id) => serde_json::json!({ "groupId": id }),
        };
        // Open Use, as the place's icon and previews require of the image.
        // Names and descriptions avoid the brand: Roblox moderates them.
        let request = serde_json::json!({
            "assetType": "Image",
            "displayName": display_name,
            "description": display_name,
            "creationContext": { "creator": creator, "assetPrivacy": "OpenUse" },
        });
        let form = multipart::Form::new()
            .part(
                "request",
                multipart::Part::text(request.to_string()).mime_str("application/json")?,
            )
            .part(
                "fileContent",
                multipart::Part::bytes(png.to_vec())
                    .file_name("image.png")
                    .mime_str("image/png")?,
            );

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
            return Err(needs_scope(
                anyhow::Error::from(ApiError::new(status, body)),
                "asset:write",
                "the image upload",
            )
            .context("uploading an image"));
        }
        let operation: Operation = serde_json::from_str(&body)
            .with_context(|| format!("reading the image upload reply: {body}"))?;
        let done = self
            .wait_for_operation(operation, "the image upload")
            .await?;

        let moderation = done
            .pointer("/moderationResult/moderationState")
            .and_then(Value::as_str);
        if moderation == Some("Rejected") {
            bail!("Roblox moderation rejected the image: {done}");
        }
        let id = done
            .get("assetId")
            .and_then(|id| match id {
                Value::String(s) => s.parse().ok(),
                Value::Number(n) => n.as_u64(),
                _ => None,
            })
            .with_context(|| format!("the finished image upload names no asset id: {done}"))?;
        Ok(UploadedImage {
            id,
            in_review: moderation == Some("Reviewing"),
        })
    }

    /// Make `image_id` the icon of the place this client writes, which for the
    /// start place is the experience's icon.
    pub async fn set_place_icon(&self, image_id: u64) -> Result<()> {
        let request = serde_json::json!({
            "assetId": self.place_id.to_string(),
            "icon": asset_path(image_id),
        });
        self.update_place("icon", request, "the icon").await
    }

    /// Take the icon off the place this client writes.
    ///
    /// An empty `icon` is the removal: measured on a test place on 2026-12-02,
    /// the operation finished and a read straight after answered `{}`.
    pub async fn clear_place_icon(&self) -> Result<()> {
        let request = serde_json::json!({
            "assetId": self.place_id.to_string(),
            "icon": "",
        });
        self.update_place("icon", request, "the icon").await
    }

    /// The image the place this client writes holds as its icon, `None` when
    /// it has none. For the start place, the experience's icon.
    ///
    /// Through the Assets API, which answers with what was set, moderated or
    /// not. Not the public thumbnail service: for an icon, that one names the
    /// universe as `targetId` rather than the image (measured 2026-12-02).
    pub async fn get_place_icon(&self) -> Result<Option<u64>> {
        #[derive(Deserialize)]
        struct PlaceIcon {
            #[serde(default)]
            icon: Option<String>,
        }

        let api_key = self.api_key_header()?.to_string();
        let url = self.api_url(&format!(
            "/assets/v1/assets/{}?readMask=icon",
            self.place_id
        ));
        let response = self
            .client
            .get(&url)
            .header("x-api-key", &api_key)
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(needs_scope(
                anyhow::Error::from(ApiError::new(status, body)),
                "asset:read",
                "the icon",
            )
            .context("reading the experience's icon"));
        }
        let parsed: PlaceIcon = serde_json::from_str(&body)
            .with_context(|| format!("reading the place's icon: {body}"))?;
        match parsed.icon.as_deref() {
            None | Some("") => Ok(None),
            Some(path) => path
                .strip_prefix("assets/")
                .and_then(|id| id.parse().ok())
                .map(Some)
                .with_context(|| format!("the place's icon is not an image asset path: {path}")),
        }
    }

    /// The place's previews: the experience page's thumbnails, in order.
    pub async fn get_place_previews(&self) -> Result<Vec<Preview>> {
        let api_key = self.api_key_header()?.to_string();
        let url = self.api_url(&format!(
            "/assets/v1/assets/{}?readMask=previews",
            self.place_id
        ));
        let response = self
            .client
            .get(&url)
            .header("x-api-key", &api_key)
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(needs_scope(
                anyhow::Error::from(ApiError::new(status, body)),
                "asset:read",
                "the thumbnail list",
            )
            .context("reading the experience's thumbnails"));
        }
        let parsed: PlacePreviews = serde_json::from_str(&body)
            .with_context(|| format!("reading the place's previews: {body}"))?;
        Ok(parsed.previews)
    }

    /// Replace the place's previews with `previews`, in that order. Anything
    /// left out is taken off the experience page.
    pub async fn set_place_previews(&self, previews: &[Preview]) -> Result<()> {
        let request = serde_json::json!({
            "assetId": self.place_id.to_string(),
            "previews": previews,
        });
        self.update_place("previews", request, "the thumbnails")
            .await
    }

    async fn update_place(&self, mask: &str, request: Value, what: &str) -> Result<()> {
        let api_key = self.api_key_header()?.to_string();
        let url = self.api_url(&format!(
            "/assets/v1/assets/{}?updateMask={mask}",
            self.place_id
        ));
        let form = multipart::Form::new().part(
            "request",
            multipart::Part::text(request.to_string()).mime_str("application/json")?,
        );
        let response = self
            .client
            .patch(&url)
            .header("x-api-key", &api_key)
            .multipart(form)
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(needs_scope(
                anyhow::Error::from(ApiError::new(status, body)),
                "asset:write",
                &format!("setting {what} on the place"),
            )
            .context(format!("setting {what} on place {}", self.place_id)));
        }
        let operation: Operation = serde_json::from_str(&body)
            .with_context(|| format!("reading the reply to setting {what}: {body}"))?;
        self.wait_for_operation(operation, &format!("setting {what}"))
            .await
            .map(|_| ())
    }

    /// Poll an Assets operation until it is done, and return its `response`.
    async fn wait_for_operation(&self, mut operation: Operation, what: &str) -> Result<Value> {
        let api_key = self.api_key_header()?.to_string();
        let Some(id) = operation
            .path
            .as_deref()
            .and_then(|p| p.strip_prefix("operations/"))
            .or(operation.operation_id.as_deref())
            .filter(|id| !id.is_empty())
            .map(str::to_string)
        else {
            bail!("Roblox answered {what} with no operation to follow");
        };
        let url = self.api_url(&format!("/assets/v1/operations/{id}"));

        for polls in 0.. {
            if operation.done {
                if let Some(error) = operation.error {
                    bail!("Roblox reported {what} as failed: {error}");
                }
                return Ok(operation.response.unwrap_or(Value::Null));
            }
            if polls == OPERATION_POLLS {
                break;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
            let response = self
                .client
                .get(&url)
                .header("x-api-key", &api_key)
                .send()
                .await?;
            let status = response.status();
            let body = response.text().await?;
            if !status.is_success() {
                return Err(anyhow::Error::from(ApiError::new(status, body))
                    .context(format!("following {what}")));
            }
            operation = serde_json::from_str(&body)
                .with_context(|| format!("reading the progress of {what}: {body}"))?;
        }
        bail!("{what} did not finish within {OPERATION_POLLS} polls (operation {id})")
    }
}

#[cfg(test)]
mod tests;
