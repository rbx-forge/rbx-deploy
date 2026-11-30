#![allow(clippy::unwrap_used)]
//! Public and private through the key, against a fake Roblox.
//!
//! The switch and the read-back are two services: `apis.roblox.com` for the
//! switch, `develop.roblox.com` for the anonymous read. Both point at the same
//! mock here, whose paths do not overlap, so a test sees the order they
//! arrived in.

use serde_json::json;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::api::RbxClient;
use crate::config::{Access, Audience};

const UNIVERSE: u64 = 1234567890;

fn switch_path(verb: &str) -> String {
    format!("/legacy-develop/v1/universes/{UNIVERSE}/{verb}")
}

fn state_path() -> String {
    format!("/v1/universes/{UNIVERSE}")
}

/// A key and no cookie: the point of the route is that none is needed.
fn client(server: &MockServer) -> RbxClient {
    RbxClient::new(Some("test-key".into()), None, UNIVERSE, 1, false, None)
        .with_base_url(server.uri())
        .with_legacy_base_url(server.uri())
}

async fn switch_answers(server: &MockServer, verb: &str, status: u16) {
    Mock::given(method("POST"))
        .and(path(switch_path(verb)))
        .and(header("x-api-key", "test-key"))
        .respond_with(ResponseTemplate::new(status).set_body_json(json!({})))
        .mount(server)
        .await;
}

async fn state_reads(server: &MockServer, active: bool, audiences: &[u8]) {
    Mock::given(method("GET"))
        .and(path(state_path()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "isActive": active, "audiences": audiences })),
        )
        .mount(server)
        .await;
}

async fn paths(server: &MockServer) -> Vec<String> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect()
}

#[tokio::test]
async fn public_activates_with_the_key_then_reads_the_state_back() {
    let server = MockServer::start().await;
    switch_answers(&server, "activate", 200).await;
    state_reads(&server, true, &[4]).await;

    client(&server)
        .set_universe_access(&Access::Public)
        .await
        .unwrap();

    // Read first (the audience check), then switch, then read back.
    assert_eq!(
        paths(&server).await,
        vec![
            format!("GET {}", state_path()),
            format!("POST {}", switch_path("activate")),
            format!("GET {}", state_path())
        ]
    );
}

#[tokio::test]
async fn private_deactivates_with_the_key() {
    let server = MockServer::start().await;
    switch_answers(&server, "deactivate", 200).await;
    state_reads(&server, false, &[1]).await;

    client(&server)
        .set_universe_access(&Access::Private)
        .await
        .unwrap();

    assert_eq!(
        paths(&server).await[0],
        format!("POST {}", switch_path("deactivate"))
    );
}

/// The case measured on 2026-11-05: `activate` answered 504 and the universe
/// did go public. The status is not the result; the read-back is.
#[tokio::test]
async fn a_504_that_did_switch_is_a_success() {
    let server = MockServer::start().await;
    switch_answers(&server, "activate", 504).await;
    state_reads(&server, true, &[4]).await;

    client(&server)
        .set_universe_access(&Access::Public)
        .await
        .unwrap();
}

/// And the other half: a 504 that did not switch must not be reported as
/// done, or the lockfile would record a public universe that is private.
#[tokio::test]
async fn a_504_that_did_not_switch_is_an_error() {
    let server = MockServer::start().await;
    switch_answers(&server, "activate", 504).await;
    state_reads(&server, false, &[4]).await;

    let error = client(&server)
        .set_universe_access(&Access::Public)
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("504"), "{error}");
    assert!(error.contains("public, inactive"), "{error}");
}

/// A replica that lags behind the switch: the first read still has the old
/// state, a later one the new. Waiting is what tells this from a call that
/// did nothing.
#[tokio::test]
async fn the_read_back_waits_for_a_slow_replica() {
    let server = MockServer::start().await;
    switch_answers(&server, "activate", 200).await;
    Mock::given(method("GET"))
        .and(path(state_path()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "isActive": false, "audiences": [4] })),
        )
        .up_to_n_times(2)
        .with_priority(1)
        .mount(&server)
        .await;
    state_reads(&server, true, &[4]).await;

    client(&server)
        .set_universe_access(&Access::Public)
        .await
        .unwrap();

    let reads = paths(&server)
        .await
        .iter()
        .filter(|p| p.starts_with("GET"))
        .count();
    assert_eq!(reads, 3);
}

/// Deactivating a universe limited to friends switches it off, and the
/// audience stays. Reporting that as private would be a lie the next `pull`
/// contradicts, so it is an error that says what is left.
#[tokio::test]
async fn an_audience_the_switch_left_behind_is_an_error() {
    let server = MockServer::start().await;
    switch_answers(&server, "deactivate", 200).await;
    state_reads(&server, false, &[1, 3]).await;

    let error = client(&server)
        .set_universe_access(&Access::Private)
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("limited (friends)"), "{error}");
    assert!(error.contains("Creator Hub"), "{error}");
}

/// A 403 on activate is either the scope or the questionnaire, and Roblox's
/// message does not say which. Both are named, and nothing is read back for a
/// call that was refused.
#[tokio::test]
async fn a_refused_activate_names_the_scope_and_the_questionnaire() {
    let server = MockServer::start().await;
    switch_answers(&server, "activate", 403).await;
    state_reads(&server, true, &[4]).await;

    let error = client(&server)
        .set_universe_access(&Access::Public)
        .await
        .unwrap_err();
    let chain = format!("{error:#}");

    assert!(chain.contains("legacy-universe:manage"), "{chain}");
    assert!(chain.contains("questionnaire"), "{chain}");
    assert_eq!(
        paths(&server).await,
        vec![
            format!("GET {}", state_path()),
            format!("POST {}", switch_path("activate"))
        ],
        "the audience check, the refused call, and no read-back after a 4xx"
    );
}

/// Measured on 2026-11-30: a universe whose audience was narrowed to Editors
/// in the Creator Hub answered `activate` with 504 and came back active and
/// still not public. The key cannot change the audience, so this is refused
/// before anything is sent, naming the audience and the way out.
#[tokio::test]
async fn an_audience_without_everyone_is_refused_before_activating() {
    let server = MockServer::start().await;
    switch_answers(&server, "activate", 504).await;
    state_reads(&server, false, &[1]).await;

    let error = client(&server)
        .set_universe_access(&Access::Public)
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("Editors"), "{error}");
    assert!(error.contains("does not include Everyone"), "{error}");
    assert!(error.contains("Creator Hub"), "{error}");
    assert!(error.contains("nothing was sent"), "{error}");
    assert_eq!(
        paths(&server).await,
        vec![format!("GET {}", state_path())],
        "activate must not be called"
    );
}

/// If the audience changes between the check and the switch, the read-back
/// still says what is wrong in the same terms.
#[tokio::test]
async fn a_read_back_without_everyone_names_the_audience() {
    let server = MockServer::start().await;
    switch_answers(&server, "activate", 504).await;
    Mock::given(method("GET"))
        .and(path(state_path()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "isActive": false, "audiences": [4] })),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    state_reads(&server, true, &[1, 2]).await;

    let error = client(&server)
        .set_universe_access(&Access::Public)
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("Editors, Playtesters"), "{error}");
    assert!(error.contains("does not include Everyone"), "{error}");
}

#[tokio::test]
async fn a_refused_deactivate_names_the_scope() {
    let server = MockServer::start().await;
    switch_answers(&server, "deactivate", 403).await;

    let error = client(&server)
        .set_universe_access(&Access::Private)
        .await
        .unwrap_err();
    let chain = format!("{error:#}");

    assert!(chain.contains("legacy-universe:manage"), "{chain}");
    assert!(!chain.contains("questionnaire"), "{chain}");
}

#[tokio::test]
async fn no_key_fails_before_any_request() {
    let server = MockServer::start().await;
    let error = RbxClient::new(None, Some("a-cookie".into()), UNIVERSE, 1, false, None)
        .with_base_url(server.uri())
        .with_legacy_base_url(server.uri())
        .set_universe_access(&Access::Public)
        .await
        .unwrap_err();

    assert!(error.to_string().contains("api-key"), "{error}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

/// `limited` has no key route for its audience, so it still needs the cookie,
/// and never reaches the key route.
#[tokio::test]
async fn limited_still_needs_the_cookie() {
    let server = MockServer::start().await;
    let error = client(&server)
        .set_universe_access(&Access::Limited([Audience::Friends].into()))
        .await
        .unwrap_err();

    assert!(error.to_string().contains("cookie"), "{error}");
    assert!(server.received_requests().await.unwrap().is_empty());
}
