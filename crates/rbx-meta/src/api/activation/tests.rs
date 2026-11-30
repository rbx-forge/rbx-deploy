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
        paths(&server).await[1],
        format!("POST {}", switch_path("deactivate")),
        "after the state read that decides whether an audience needs writing"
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
    assert!(error.contains("private, inactive"), "{error}");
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

/// The case that made the model change: deactivate leaves the audience
/// alone (measured 2026-11-30), so a public universe comes back inactive
/// with `[Everyone]` still listed. Nobody but editors can join it: that is
/// private, and the switch succeeded.
#[tokio::test]
async fn deactivating_a_public_universe_reads_back_private() {
    let server = MockServer::start().await;
    switch_answers(&server, "deactivate", 200).await;
    state_reads(&server, false, &[4]).await;

    client(&server)
        .set_universe_access(&Access::Private)
        .await
        .unwrap();
}

/// Playtesters can join an inactive universe, so one left in the audience
/// keeps it limited. The switch-off stays done; the run fails, says the key
/// cannot clear the audience, and gives both ways out.
#[tokio::test]
async fn playtesters_left_in_the_audience_are_an_error_after_deactivating() {
    let server = MockServer::start().await;
    switch_answers(&server, "deactivate", 200).await;
    state_reads(&server, false, &[1, 2]).await;

    let error = client(&server)
        .set_universe_access(&Access::Private)
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("Playtesters"), "{error}");
    assert!(error.contains("limited (playtesters)"), "{error}");
    assert!(error.contains("cannot change an audience"), "{error}");
    assert!(error.contains("Creator Hub"), "{error}");
    assert!(error.contains("visibility = \"limited\""), "{error}");
    assert!(error.contains("With a cookie"), "{error}");
    assert_eq!(
        paths(&server).await[1],
        format!("POST {}", switch_path("deactivate")),
        "the deactivate is sent: switching off is the half that matters"
    );
}

/// Who can play, read from both fields, through the read `pull`, `init`,
/// `check` and `sync` use.
#[tokio::test]
async fn who_can_play_is_read_from_both_fields() {
    let cases: [(bool, &[u8], Access); 7] = [
        // Inactive: private whatever the list says, except Playtesters.
        (false, &[4], Access::Private),
        (false, &[1, 3], Access::Private),
        (false, &[1], Access::Private),
        (
            false,
            &[2, 3],
            Access::Limited([Audience::Playtesters].into()),
        ),
        // Active: the list decides.
        (true, &[1], Access::Private),
        (true, &[4], Access::Public),
        (
            true,
            &[1, 2, 3],
            Access::Limited([Audience::Playtesters, Audience::Friends].into()),
        ),
    ];
    for (active, audiences, expected) in cases {
        let server = MockServer::start().await;
        state_reads(&server, active, audiences).await;
        let read = client(&server).get_universe_access().await.unwrap();
        assert_eq!(
            read,
            Some(expected),
            "isActive {active}, audiences {audiences:?}"
        );
    }
}

/// A value this build does not know is not coerced into a setting.
#[tokio::test]
async fn an_unknown_audience_is_not_confirmed() {
    let server = MockServer::start().await;
    state_reads(&server, false, &[9]).await;
    assert_eq!(client(&server).get_universe_access().await.unwrap(), None);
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
    assert!(error.contains("With a cookie"), "{error}");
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
    state_reads(&server, true, &[4]).await;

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

const CONFIG_PATH: &str = "/v2/universes/1234567890/configuration";

/// A key and a cookie, the develop host (state and audience) and
/// `apis.roblox.com` (switch) on one mock.
fn client_with_cookie(server: &MockServer) -> RbxClient {
    RbxClient::new(
        Some("test-key".into()),
        Some("a-cookie".into()),
        UNIVERSE,
        1,
        false,
        None,
    )
    .with_base_url(server.uri())
    .with_legacy_base_url(server.uri())
}

/// The first state read answers `first`; every later one `then`.
async fn state_then(server: &MockServer, first: (bool, &[u8]), then: (bool, &[u8])) {
    Mock::given(method("GET"))
        .and(path(state_path()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "isActive": first.0, "audiences": first.1 })),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(server)
        .await;
    state_reads(server, then.0, then.1).await;
}

async fn config_accepts(server: &MockServer) {
    Mock::given(method("PATCH"))
        .and(path(CONFIG_PATH))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .mount(server)
        .await;
}

async fn audiences_written(server: &MockServer) -> Vec<serde_json::Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == CONFIG_PATH)
        .map(|r| serde_json::from_slice::<serde_json::Value>(&r.body).unwrap()["audiences"].clone())
        .collect()
}

/// A universe 0.20.1 made private (inactive, Editors only) going public with
/// a cookie at hand: Everyone is written with the cookie first, as 0.20.1
/// did, then the key switches it on.
#[tokio::test]
async fn with_a_cookie_going_public_writes_everyone_first() {
    let server = MockServer::start().await;
    switch_answers(&server, "activate", 200).await;
    config_accepts(&server).await;
    state_then(&server, (false, &[1]), (true, &[4])).await;

    client_with_cookie(&server)
        .set_universe_access(&Access::Public)
        .await
        .unwrap();

    assert_eq!(
        paths(&server).await,
        vec![
            format!("GET {}", state_path()),
            format!("PATCH {CONFIG_PATH}"),
            format!("POST {}", switch_path("activate")),
            format!("GET {}", state_path()),
        ]
    );
    assert_eq!(audiences_written(&server).await, vec![json!([4])]);
}

/// Playtesters listed and going private, with a cookie: the key switches the
/// universe off first, then the cookie writes Editors only.
#[tokio::test]
async fn with_a_cookie_going_private_removes_playtesters_after_the_switch() {
    let server = MockServer::start().await;
    switch_answers(&server, "deactivate", 200).await;
    config_accepts(&server).await;
    state_then(&server, (true, &[1, 2, 3]), (false, &[1])).await;

    client_with_cookie(&server)
        .set_universe_access(&Access::Private)
        .await
        .unwrap();

    assert_eq!(
        paths(&server).await,
        vec![
            format!("GET {}", state_path()),
            format!("POST {}", switch_path("deactivate")),
            format!("PATCH {CONFIG_PATH}"),
            format!("GET {}", state_path()),
        ]
    );
    assert_eq!(audiences_written(&server).await, vec![json!([1])]);
}

/// A cookie is used only when the key cannot reach the target: an audience
/// that already includes Everyone is switched with the key alone.
#[tokio::test]
async fn a_cookie_is_not_used_when_the_key_is_enough() {
    let server = MockServer::start().await;
    switch_answers(&server, "activate", 200).await;
    config_accepts(&server).await;
    state_then(&server, (false, &[4]), (true, &[4])).await;

    client_with_cookie(&server)
        .set_universe_access(&Access::Public)
        .await
        .unwrap();

    assert!(audiences_written(&server).await.is_empty());
}

/// A 429 is Roblox asking to slow down, not a missing scope or questionnaire.
#[tokio::test]
async fn a_rate_limited_switch_is_not_called_a_refusal() {
    let server = MockServer::start().await;
    switch_answers(&server, "activate", 429).await;
    state_reads(&server, false, &[4]).await;

    let error = client(&server)
        .set_universe_access(&Access::Public)
        .await
        .unwrap_err();
    let chain = format!("{error:#}");

    assert!(chain.contains("rate-limited"), "{chain}");
    assert!(!chain.contains("legacy-universe:manage"), "{chain}");
    assert!(!chain.contains("questionnaire"), "{chain}");
}

/// The switch was sent: one failed read-back is tried again within the
/// attempts, not reported as the end of the run.
#[tokio::test]
async fn a_failed_read_back_is_tried_again() {
    let server = MockServer::start().await;
    switch_answers(&server, "deactivate", 200).await;
    // The read before the switch, then one 503, then the state.
    Mock::given(method("GET"))
        .and(path(state_path()))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({ "isActive": true, "audiences": [4] })),
        )
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(state_path()))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .with_priority(2)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(state_path()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "isActive": false, "audiences": [4] })),
        )
        .with_priority(3)
        .mount(&server)
        .await;

    client(&server)
        .set_universe_access(&Access::Private)
        .await
        .unwrap();
}

#[test]
fn the_audience_to_write_is_what_0_20_1_sent() {
    use super::audience_to_write;
    assert_eq!(audience_to_write(&Access::Public, &[1]), Some(vec![4]));
    assert_eq!(audience_to_write(&Access::Public, &[1, 2]), Some(vec![4]));
    assert_eq!(audience_to_write(&Access::Public, &[4]), None);
    assert_eq!(audience_to_write(&Access::Private, &[1, 2]), Some(vec![1]));
    assert_eq!(audience_to_write(&Access::Private, &[4]), None);
    assert_eq!(audience_to_write(&Access::Private, &[1, 3]), None);
}

/// Everyone was written with the cookie, then the activate was refused: the
/// universe is half changed, and the error says from what to what, and that
/// the next run finishes once the cause is fixed.
#[tokio::test]
async fn a_refused_activate_after_the_audience_write_says_it_was_written() {
    let server = MockServer::start().await;
    switch_answers(&server, "activate", 403).await;
    config_accepts(&server).await;
    state_reads(&server, false, &[1, 2]).await;

    let error = client_with_cookie(&server)
        .set_universe_access(&Access::Public)
        .await
        .unwrap_err();
    let chain = format!("{error:#}");

    assert!(chain.contains("already changed"), "{chain}");
    assert!(
        chain.contains("from Editors, Playtesters to Everyone"),
        "{chain}"
    );
    assert!(chain.contains("next sync finishes"), "{chain}");
    assert!(chain.contains("legacy-universe:manage"), "{chain}");
}

/// Going private, the read before the switch failing does not block it:
/// switching off is the safe direction, and the read-back still decides.
#[tokio::test]
async fn a_failed_read_before_deactivating_does_not_block_it() {
    let server = MockServer::start().await;
    switch_answers(&server, "deactivate", 200).await;
    Mock::given(method("GET"))
        .and(path(state_path()))
        .respond_with(ResponseTemplate::new(503))
        .up_to_n_times(1)
        .with_priority(1)
        .mount(&server)
        .await;
    state_reads(&server, false, &[1]).await;

    client(&server)
        .set_universe_access(&Access::Private)
        .await
        .unwrap();
    assert!(paths(&server)
        .await
        .contains(&format!("POST {}", switch_path("deactivate"))));
}

/// Going private with Playtesters listed: the switch-off landed, the cookie
/// write did not. The error says the universe is already off.
#[tokio::test]
async fn a_failed_audience_write_after_deactivating_says_it_is_off() {
    let server = MockServer::start().await;
    switch_answers(&server, "deactivate", 200).await;
    Mock::given(method("PATCH"))
        .and(path(CONFIG_PATH))
        .respond_with(ResponseTemplate::new(500).set_body_json(json!({})))
        .mount(&server)
        .await;
    state_reads(&server, true, &[1, 2]).await;

    let error = client_with_cookie(&server)
        .set_universe_access(&Access::Private)
        .await
        .unwrap_err();
    let chain = format!("{error:#}");
    assert!(chain.contains("already switched off"), "{chain}");
}
