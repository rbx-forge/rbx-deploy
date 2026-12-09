//! Calls this workspace sends without any credential, on purpose.
//!
//! The path checks above see a route move or vanish. They do not see Roblox
//! stop documenting anonymous access to it, which is how the badge reads
//! changed on 2026-12-08: same paths, a `security` list that gained
//! `badge:read` and, for the free badge quota, lost its empty entry. A call
//! that relies on sending nothing would start failing with no red test.
//!
//! So each call listed here must keep an empty requirement (`{}`) in the
//! `security` of the operation the spec documents for it.

use crate::{paths::*, spec::*};

/// A call sent with no key and no cookie.
struct Anonymous {
    /// Where the request is built, for the failure message.
    file: &'static str,
    host: &'static str,
    method: &'static str,
    route: &'static str,
    /// Why it goes without a key.
    why: &'static str,
}

const ANONYMOUS: &[Anonymous] = &[Anonymous {
    file: "crates/rbx-shop/src/api/badges.rs",
    host: "https://badges.roblox.com",
    method: "get",
    route: "/v1/badges/{badgeId}",
    why: "refuses a `badge:read` narrowed to one universe (403, measured 2026-12-09) \
          and answers a disabled badge of a private universe without a key",
}];

/// The `security` list of `method` on the spec path documenting `route` on
/// `host`, or `None` when the spec does not document it there.
fn security<'a>(
    document: &'a serde_json::Value,
    index: &SpecIndex,
    host: &str,
    method: &str,
    route: &str,
) -> Option<&'a serde_json::Value> {
    let spec_path = index.get(&(host.to_string(), normalise(route)))?;
    Some(&document["paths"][spec_path][method]["security"])
}

fn allows_anonymous(security: &serde_json::Value) -> bool {
    security.as_array().is_some_and(|entries| {
        entries
            .iter()
            .any(|e| e.as_object().is_some_and(|o| o.is_empty()))
    })
}

#[test]
fn every_call_sent_without_a_key_is_still_documented_as_anonymous() {
    let root = repo_root();
    let (index, provenance) = load_spec(&root);
    let document = load_document(&root);

    let mut problems = Vec::new();
    for call in ANONYMOUS {
        let label = format!(
            "{} {}{} ({})",
            call.method.to_uppercase(),
            call.host,
            call.route,
            call.file
        );
        match security(&document, &index, call.host, call.method, call.route) {
            None => problems.push(format!("  {label}: not documented on that host")),
            Some(security) if !allows_anonymous(security) => problems.push(format!(
                "  {label}: security is now {security}\n    sent without a key because it {}",
                call.why
            )),
            Some(_) => {}
        }
    }

    assert!(
        problems.is_empty(),
        "these calls are sent without a key, and the spec ({provenance}) no longer \
         documents them as anonymous:\n\n{}\n\nCheck the route live with no key. If Roblox \
         now refuses it, send the scope the spec names and update the scopes the docs list.",
        problems.join("\n")
    );
}

mod guards {
    use super::allows_anonymous;
    use serde_json::json;

    #[test]
    fn an_empty_requirement_is_anonymous_and_a_scoped_one_is_not() {
        assert!(allows_anonymous(&json!([{}, { "roblox-api-key": [] }])));
        assert!(!allows_anonymous(
            &json!([{ "roblox-api-key": [] }, { "roblox-oauth2": ["badge:read"] }])
        ));
        assert!(!allows_anonymous(&json!(null)));
    }
}
