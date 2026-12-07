#![allow(clippy::unwrap_used)]
//! The Assets API calls for the experience's own media, against a fake
//! Roblox shaped like the replies measured on 2026-11-30.

use serde_json::json;
use wiremock::matchers::{body_string_contains, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{ImageCreator, Preview, UploadedImage};
use crate::api::RbxClient;

const UNIVERSE: u64 = 1234567890;
const PLACE: u64 = 109876543210987;

fn client(server: &MockServer) -> RbxClient {
    RbxClient::new(Some("test-key".into()), None, UNIVERSE, PLACE, false, None)
        .with_base_url(server.uri())
}

async fn owner(server: &MockServer, body: serde_json::Value) {
    Mock::given(method("GET"))
        .and(path(format!("/cloud/v2/universes/{UNIVERSE}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

fn root(place: u64) -> String {
    format!("universes/{UNIVERSE}/places/{place}")
}

#[tokio::test]
async fn the_owner_is_a_group_or_a_user() {
    let server = MockServer::start().await;
    owner(
        &server,
        json!({ "group": "groups/42", "rootPlace": root(PLACE) }),
    )
    .await;
    assert_eq!(
        client(&server).own_media_owner().await.unwrap(),
        ImageCreator::Group("42".into())
    );

    let server = MockServer::start().await;
    owner(
        &server,
        json!({ "user": "users/7", "rootPlace": root(PLACE) }),
    )
    .await;
    assert_eq!(
        client(&server).own_media_owner().await.unwrap(),
        ImageCreator::User("7".into())
    );
}

/// The own icon and thumbnails are the start place's. Another place would
/// take them and the experience page would never show them.
#[tokio::test]
async fn a_place_that_is_not_the_start_place_is_refused() {
    let server = MockServer::start().await;
    owner(
        &server,
        json!({ "group": "groups/42", "rootPlace": root(555) }),
    )
    .await;

    let error = client(&server).own_media_owner().await.unwrap_err();
    assert!(error.to_string().contains("not the start place"), "{error}");
    assert!(error.to_string().contains("555"), "{error}");
}

/// The upload answers an operation; the id is read once it is done, and
/// arrives as a string.
#[tokio::test]
async fn an_upload_is_followed_to_its_asset_id() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/assets/v1/assets"))
        .and(header("x-api-key", "test-key"))
        .and(body_string_contains("\"userId\":\"7\""))
        .and(body_string_contains("\"assetPrivacy\":\"OpenUse\""))
        .and(body_string_contains("name=\"request\""))
        .and(body_string_contains("name=\"fileContent\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "path": "operations/abc", "operationId": "abc", "done": false
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/assets/v1/operations/abc"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "path": "operations/abc", "done": true,
            "response": { "assetId": "555", "moderationResult": { "moderationState": "Reviewing" } }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let image = client(&server)
        .upload_image_asset(
            &[1, 2, 3],
            &ImageCreator::User("7".into()),
            "Experience icon",
        )
        .await
        .unwrap();
    assert_eq!(
        image,
        UploadedImage {
            id: 555,
            in_review: true
        }
    );
}

/// The spec made `operationId` required and `path` nullable on 2026-12-05.
/// Not seen live yet, so this is the shape the spec allows: no `path` at all.
#[tokio::test]
async fn an_operation_without_a_path_is_followed_by_its_id() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/assets/v1/assets"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "operationId": "xyz", "done": false
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/assets/v1/operations/xyz"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "operationId": "xyz", "done": true,
            "response": { "assetId": "556" }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let image = client(&server)
        .upload_image_asset(
            &[1, 2, 3],
            &ImageCreator::User("7".into()),
            "Experience icon",
        )
        .await
        .unwrap();
    assert_eq!(image.id, 556);
}

#[tokio::test]
async fn a_rejected_image_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/assets/v1/assets"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "path": "operations/abc", "done": true,
            "response": { "assetId": "555", "moderationResult": { "moderationState": "Rejected" } }
        })))
        .mount(&server)
        .await;

    let error = client(&server)
        .upload_image_asset(&[1], &ImageCreator::Group("42".into()), "Experience icon")
        .await
        .unwrap_err();
    assert!(error.to_string().contains("rejected"), "{error}");
}

#[tokio::test]
async fn a_refused_upload_names_the_scope() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/assets/v1/assets"))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "message": "Forbidden" })))
        .mount(&server)
        .await;

    let error = client(&server)
        .upload_image_asset(&[1], &ImageCreator::Group("42".into()), "Experience icon")
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("asset:write"), "{error:#}");
}

/// The whole list goes in one PATCH, in order, under the `previews` mask.
#[tokio::test]
async fn previews_are_written_whole_and_in_order() {
    let server = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path(format!("/assets/v1/assets/{PLACE}")))
        .and(query_param("updateMask", "previews"))
        .and(body_string_contains("name=\"request\""))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "path": "operations/p", "done": true, "response": {}
        })))
        .expect(1)
        .mount(&server)
        .await;

    client(&server)
        .set_place_previews(&[
            Preview::image(2),
            Preview {
                asset: "assets/1".into(),
                alt_text: Some("kept".into()),
            },
        ])
        .await
        .unwrap();

    let sent = request_json(&server).await;
    assert_eq!(sent["assetId"], json!(PLACE.to_string()));
    assert_eq!(
        sent["previews"],
        json!([{ "asset": "assets/2" }, { "asset": "assets/1", "altText": "kept" }])
    );
}

/// The JSON of the `request` part of the first multipart body received.
pub(crate) async fn request_json(server: &MockServer) -> serde_json::Value {
    let requests = server.received_requests().await.unwrap();
    let body = String::from_utf8_lossy(&requests[0].body).to_string();
    let start = body.find('{').unwrap();
    let end = body.rfind('}').unwrap();
    serde_json::from_str(&body[start..=end]).unwrap()
}

#[tokio::test]
async fn previews_are_read_with_their_alt_text() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/assets/v1/assets/{PLACE}")))
        .and(query_param("readMask", "previews"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "previews": [{ "asset": "assets/9", "altText": "a" }]
        })))
        .mount(&server)
        .await;

    let previews = client(&server).get_place_previews().await.unwrap();
    assert_eq!(previews[0].asset_id(), Some(9));
    assert_eq!(previews[0].alt_text.as_deref(), Some("a"));
}

#[tokio::test]
async fn a_refused_read_names_the_scope() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/assets/v1/assets/{PLACE}")))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "message": "Forbidden" })))
        .mount(&server)
        .await;

    let error = client(&server).get_place_previews().await.unwrap_err();
    assert!(format!("{error:#}").contains("asset:read"), "{error:#}");
}

/// A PATCH whose operation ends in an error is not a success.
#[tokio::test]
async fn a_failed_operation_is_an_error() {
    let server = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path(format!("/assets/v1/assets/{PLACE}")))
        .and(query_param("updateMask", "icon"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "path": "operations/i", "done": false
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/assets/v1/operations/i"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "path": "operations/i", "done": true,
            "error": { "code": 3, "message": "Icon must be square" }
        })))
        .mount(&server)
        .await;

    let error = client(&server).set_place_icon(555).await.unwrap_err();
    assert!(error.to_string().contains("square"), "{error}");
}

/// The two shapes measured on 2026-12-02: an asset path, and `{}` for a place
/// with no icon.
#[tokio::test]
async fn the_icon_is_read_as_an_image_id_or_none() {
    for (body, expected) in [
        (json!({ "icon": "assets/139" }), Some(139)),
        (json!({}), None),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/assets/v1/assets/{PLACE}")))
            .and(query_param("readMask", "icon"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;

        assert_eq!(client(&server).get_place_icon().await.unwrap(), expected);
    }
}

#[tokio::test]
async fn a_refused_icon_read_names_the_scope() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/assets/v1/assets/{PLACE}")))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "message": "Forbidden" })))
        .mount(&server)
        .await;

    let error = client(&server).get_place_icon().await.unwrap_err();
    assert!(format!("{error:#}").contains("asset:read"), "{error:#}");
}

/// The removal is an empty `icon` under the `icon` mask.
#[tokio::test]
async fn the_icon_is_removed_with_an_empty_path() {
    let server = MockServer::start().await;
    Mock::given(method("PATCH"))
        .and(path(format!("/assets/v1/assets/{PLACE}")))
        .and(query_param("updateMask", "icon"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "path": "operations/r", "done": true, "response": {}
        })))
        .expect(1)
        .mount(&server)
        .await;

    client(&server).clear_place_icon().await.unwrap();

    let sent = request_json(&server).await;
    assert_eq!(sent["assetId"], json!(PLACE.to_string()));
    assert_eq!(sent["icon"], json!(""));
}
