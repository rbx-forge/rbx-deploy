//! The field-level half of `coverage`: on a route this workspace writes to,
//! every field the spec documents is sent or declined.
//!
//! `forms` and `bodies` check that what is sent is documented, which says
//! nothing about a field Roblox adds to a route already in use. That is how
//! `isTrialEnabled` arrived on the game pass create and update forms with
//! nothing in CI to mention it. This is the same "called or declined" rule
//! `coverage` applies to endpoints, one level down: a new field fails until
//! somebody decides to send it or writes down why not.

use serde_json::{Map, Value};

use crate::spec::*;

/// A field a route documents that the code deliberately does not send:
/// `(field, reason)`. The reason is one line, read by whoever wonders why.
pub(crate) type Declined = (&'static str, &'static str);

/// What is wrong with sending `sent` to a route documenting `properties`, as
/// far as coverage goes, given what it declines.
///
/// A declined entry has to stay true like every allowlist in this crate: one
/// naming a field the route no longer documents, or one the code now sends,
/// is reported too, or it would quietly exempt the field again the day the
/// call stops sending it.
pub(crate) fn coverage(
    spec: &Value,
    properties: &Map<String, Value>,
    sent: &[String],
    declined: &[Declined],
) -> Vec<String> {
    let is_sent = |field: &str| sent.iter().any(|f| f == field);
    let mut found = Vec::new();

    for (field, property) in properties {
        if is_sent(field) || declined.iter().any(|(d, _)| d == field) {
            continue;
        }
        found.push(format!(
            "documents `{field}` (\"{}\"), which is neither sent nor declined. Either send \
             it, or add it to this route's `declined` list with a one-line reason.",
            description(spec, property)
        ));
    }

    for (field, reason) in declined {
        if !properties.contains_key(*field) {
            found.push(format!(
                "declines `{field}`, which the route no longer documents. Remove the entry \
                 (it read: {reason})."
            ));
        } else if is_sent(field) {
            found.push(format!(
                "declines `{field}` and sends it too. Remove the entry (it read: {reason})."
            ));
        } else if reason.trim().is_empty() {
            found.push(format!("declines `{field}` without saying why."));
        }
    }

    found
}

/// A property's description, wherever the spec put it: on the property, on
/// the schema it references, or on the one schema an `allOf` wraps. On one
/// line, and short enough to read in a failure message.
fn description(spec: &Value, property: &Value) -> String {
    let candidates = [
        &property["description"],
        &resolve(spec, property)["description"],
        &resolve(spec, &property["allOf"][0])["description"],
    ];
    let text = candidates
        .into_iter()
        .find_map(Value::as_str)
        .unwrap_or("no description");
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match one_line.char_indices().nth(200) {
        Some((at, _)) => format!("{}...", &one_line[..at]),
        None => one_line,
    }
}

mod guards {
    use super::*;
    use serde_json::json;

    fn properties() -> Map<String, Value> {
        json!({
            "name": { "type": "string", "description": "The name." },
            "isTrialEnabled": { "type": "boolean", "description": "Whether trials\n  are on." },
            "file": { "$ref": "#/components/schemas/File" },
        })
        .as_object()
        .cloned()
        .unwrap()
    }

    fn spec() -> Value {
        json!({ "components": { "schemas": { "File": { "description": "An image." } } } })
    }

    fn check(sent: &[&str], declined: &[Declined]) -> Vec<String> {
        let sent: Vec<String> = sent.iter().map(|s| s.to_string()).collect();
        coverage(&spec(), &properties(), &sent, declined)
    }

    #[test]
    fn a_route_whose_fields_are_all_sent_or_declined_has_no_problem() {
        assert!(check(&["name", "isTrialEnabled", "file"], &[]).is_empty());
        assert!(check(&["name", "isTrialEnabled"], &[("file", "sent elsewhere")]).is_empty());
    }

    /// The case this module exists for, and what the message has to carry:
    /// the field, what the spec says it does, and the two ways out.
    #[test]
    fn a_new_field_is_reported_with_its_description_and_both_ways_out() {
        let found = check(&["name", "file"], &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("`isTrialEnabled`"), "{found:?}");
        assert!(found[0].contains("Whether trials are on."), "{found:?}");
        assert!(found[0].contains("send"), "{found:?}");
        assert!(found[0].contains("`declined`"), "{found:?}");
    }

    #[test]
    fn a_referenced_property_is_described_by_the_schema_it_names() {
        let found = check(&["name", "isTrialEnabled"], &[]);
        assert!(found[0].contains("An image."), "{found:?}");
    }

    #[test]
    fn a_declined_field_the_route_dropped_is_reported() {
        let found = check(
            &["name", "isTrialEnabled", "file"],
            &[("expectedCost", "x")],
        );
        assert!(found[0].contains("no longer documents"), "{found:?}");
    }

    #[test]
    fn a_declined_field_that_is_now_sent_is_reported() {
        let found = check(&["name", "isTrialEnabled", "file"], &[("file", "x")]);
        assert!(found[0].contains("sends it too"), "{found:?}");
    }

    #[test]
    fn a_declined_field_needs_a_reason() {
        let found = check(&["name", "isTrialEnabled"], &[("file", " ")]);
        assert!(found[0].contains("without saying why"), "{found:?}");
    }
}
