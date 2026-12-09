//! Early-warning alarm for Roblox API drift.
//!
//! This test extracts every Roblox endpoint URL this workspace actually calls
//! and asserts each one still exists in the vendored OpenAPI document at
//! `spec/openapi.json`. When Roblox moves or removes an endpoint, this test
//! goes red in CI instead of a user hitting `Failed to parse response` at
//! runtime.
//!
//! It reads source files as plain text and the spec as plain JSON. It compiles
//! against nothing in this workspace on purpose, so it keeps working while
//! other crates are mid-refactor.
//!
//! # What this checks, honestly
//!
//! The vendored document is broader than its `cloud/v2` reputation suggests.
//! Its top-level `servers` entry is `https://apis.roblox.com`, but individual
//! operations override that with per-operation `servers` blocks naming the
//! legacy hosts: `develop.roblox.com`, `games.roblox.com`,
//! `groups.roblox.com`, `badges.roblox.com`, `thumbnails.roblox.com`,
//! `users.roblox.com`, `assetdelivery.roblox.com`, `economy.roblox.com` and
//! others. So a large part of our legacy surface *is* checkable here, and this
//! test checks it. Matching is host-aware: a path is only considered present
//! if the spec documents it **on the same host** we call it on. Without that,
//! our `games.roblox.com/v1/games` would spuriously "match" an unrelated
//! `/v1/games` documented on a different host.
//!
//! # The URL shapes it recognises
//!
//! Extraction is a text scan, so it only sees the shapes it was taught. These
//! are all of them, and a call written any other way contributes **nothing**
//! to this test while still compiling and running fine:
//!
//! | shape | example |
//! | --- | --- |
//! | an absolute URL in one literal | `"https://games.roblox.com/v1/games"` |
//! | a `const` base interpolated by name | `format!("{BASE}/v1/games/{id}")` |
//! | a `const` base interpolated positionally | `format!("{}/v1/games", BASE)` |
//! | a relative path within three lines of a `.join(` | `base.join(&format!("/cloud/v2/universes/{id}"))` |
//! | the same, through a `self.<base>_url(` helper | `self.legacy_url(&format!("/v1/universes/{id}"))` |
//! | a path `const` leading a joined `format!` | `self.legacy_url(&format!("{}/{id}", UNIVERSES))` |
//!
//! Two supporting conventions make those work: a `const` holding an absolute
//! URL is a *prefix*, never an endpoint on its own, and a non-default
//! `ApiBase` field named `<name>` is fed by a `const <NAME>_HOST` so that
//! `self.develop.join(...)` resolves to the right host rather than to Open
//! Cloud (see `join_receiver_host`).
//!
//! **Adding a new shape is a change to this file too.** A helper that
//! concatenates path fragments, a table of `const` endpoints, a builder: none
//! of them are recognised, and the crate that introduces one silently drops
//! out of the checked set. Two guards exist for that: `MINIMUM_ENDPOINTS`
//! catches gross breakage, and
//! [`every_crate_that_calls_roblox_contributes_an_endpoint`] catches the
//! narrow case of one crate, which is how the net actually erodes.
//!
//! # What this deliberately does not check
//!
//! - **`crates/rbx-probe/`** is skipped. It exists to send a raw request to an
//!   arbitrary user-supplied path; its paths are inputs, not call sites, so
//!   there is nothing to verify against the spec.
//! - **`crates/*/tests/`** is skipped. Those paths point at wiremock servers.
//! - **`#[cfg(test)]` items** are skipped, one item at a time: the attribute
//!   and the item it guards are blanked out, and the rest of the file is still
//!   read. Unit tests assert against fixed ids (`/cloud/v2/universes/1`),
//!   which are not real endpoint templates. This used to cut the file at the
//!   first marker and keep nothing after it, which cost every client that
//!   gated a `with_base_url` helper near the top of its module the whole of
//!   its coverage: `rbx-place`'s upload, rollback and download went with one
//!   such helper (`crates/rbx-place/src/api/mod.rs:70`, no longer
//!   `#[cfg(test)]`), and so did the configs client's publish and revisions
//!   calls, which now live in rbx-core, at `src/api/configs.rs`.
//! - **`www.roblox.com` and `create.roblox.com`** are skipped. Every use of
//!   those is a human-facing web link (a profile URL, a dashboard link) or an
//!   `Origin`/`Referer` header, not an API call.
//! - **Endpoints assembled from a `const` base plus runtime pieces** are only
//!   resolved for the simple, single-line `format!` shapes this codebase
//!   actually uses (`format!("{BASE}/x")` and `format!("{}/x", BASE)`). A
//!   `const` declaration on its own is treated as a prefix, never as an
//!   endpoint, because most of them are (`".../universes/v1"`). This is the
//!   main blind spot; see `MINIMUM_ENDPOINTS` for the guard against it
//!   silently widening.
//! - **Undocumented-by-Roblox endpoints** are listed in `KNOWN_UNDOCUMENTED`
//!   with a reason each. They are real endpoints we call that this document
//!   has never described, so they cannot be verified against it. They are not
//!   evidence of drift, and an alarm that is red on day one gets ignored.
//!
//! # Refreshing the spec
//!
//! Do not hand-edit `spec/openapi.json`. The `update-openapi` workflow
//! re-fetches it and updates `spec/source.json`. See `spec/NOTICE.md`.

mod anonymous;
mod bodies;
mod configs;
mod coverage;
mod extract;
mod extractor_guards;
mod fields;
mod forms;
mod paths;
mod responses;
mod spec;

use crate::{extract::*, paths::*, spec::*};
use std::collections::BTreeSet;

/// HTTP methods that mark a key inside an OpenAPI path item as an operation.
const METHODS: &[&str] = &[
    "get", "put", "post", "delete", "patch", "head", "options", "trace",
];

/// Hosts we build URLs for that are never API calls.
const NON_API_HOSTS: &[&str] = &["https://www.roblox.com", "https://create.roblox.com"];

/// Crate directories excluded from extraction, with the reason.
const SKIPPED_CRATES: &[(&str, &str)] = &[
    (
        "rbx-probe",
        "builds arbitrary user-supplied paths by design; its paths are inputs, not call sites",
    ),
    (
        "rbx-spec-drift",
        "this crate; the strings below are examples",
    ),
];

/// Endpoints we call that this document does not describe. Each entry is
/// `(host, path, reason)`. Paths are matched structurally, so `{}` here means
/// "any templated segment", exactly as in the extraction.
///
/// Adding to this list is a deliberate act: it says "Roblox does not describe
/// this endpoint, so we accept that we cannot get an early warning for it".
/// An entry has to stay true in both halves, and
/// [`every_known_undocumented_entry_is_called_and_still_undocumented`] fails
/// when it stops: one that matches no call site would exempt the endpoint
/// again the day a call comes back, and one whose path Roblox documents again
/// keeps a checkable call unchecked.
const KNOWN_UNDOCUMENTED: &[(&str, &str, &str)] = &[
    (
        "https://apis.roblox.com",
        "/universes/v1/universes/create",
        "legacy universe creation, used by `rbx init`; undocumented",
    ),
    (
        "https://apis.roblox.com",
        "/universes/v1/user/universes/{}/places",
        "legacy place creation, used by `rbx init`; undocumented",
    ),
    (
        "https://apis.roblox.com",
        "/experience-releases/v1beta1/experience_releases_api/release_status",
        "v1beta1 release-status API behind the creator dashboard; undocumented",
    ),
    (
        "https://apis.roblox.com",
        "/experience-releases/v1beta1/experience_releases_api/release_status/{}",
        "v1beta1 release-status API behind the creator dashboard; undocumented",
    ),
    // ── Documented once, then dropped by Roblox ───────────────────────────
    //
    // A different case from everything above: these paths were in the
    // vendored document pinned at 2026-09-01, and Roblox removed them from the
    // one published on 2026-10-02. Each was probed anonymously on 2026-10-06
    // before being listed, against a deliberately bogus path on the same host
    // as the control.
    (
        "https://groups.roblox.com",
        "/v2/users/{userId}/groups/roles",
        "dropped from the 2026-10-02 spec, still answers 200 with real data anonymously. \
         Used by `rbx init` to find which groups the caller can build in.",
    ),
    (
        "https://groups.roblox.com",
        "/v1/groups/create",
        "dropped from the 2026-10-02 spec. **Not verified, and cannot be**: a GET is absorbed \
         by the /v1/groups/{groupId} route, which answers identically for this path and \
         for a bogus one, and the only honest probe is a POST that would create a group \
         and spend Robux. Listed on the strength of the rest of the family on this host \
         still answering, and of nothing in `rbx init create-group` having been reported \
         broken. If group creation starts failing, this entry is the first place to look.",
    ),
];

/// A floor on how many endpoints extraction must find.
///
/// Without this, a refactor that changes how URLs are written would quietly
/// reduce the test to checking nothing, and it would still pass. If this trips
/// after a legitimate change, read the extraction rules above before lowering
/// it: the usual cause is a new URL-building shape that needs supporting, not
/// a number that needs editing.
///
/// Set to what extraction finds today, 61, minus a margin of 2: room for an
/// endpoint to be dropped on purpose, and too little for a broken shape to
/// hide in. Only `crates/` is read, so what rbx-core calls is not counted:
/// its own repository answers for it.
const MINIMUM_ENDPOINTS: usize = 59;

/// Crates that depend on the HTTP layer and still contribute no endpoint to
/// this check, with the reason each is legitimate.
///
/// The floor above only catches gross breakage. The failure mode in between is
/// one crate: a new domain crate builds its URLs with a shape the extractor
/// does not recognise, contributes zero, and nothing goes red: the net
/// narrows by one crate while the total stays comfortably above the floor.
/// [`every_crate_that_calls_roblox_contributes_an_endpoint`] closes that, and
/// this list is where a genuine exception is admitted out loud.
///
/// An entry here is a claim that the crate calls no Roblox endpoint of its
/// own, not that its endpoints are hard to extract. If the extractor cannot
/// see a call the crate really makes, teach the extractor.
///
/// **Empty on purpose.** It held `rbx-config` for as long as that crate owned
/// the configs client, and the entry outlived the fact: the client moved to
/// `rbx_core::api::configs`, `rbx-config` stopped touching HTTP at all, and
/// what was left was an exemption covering a crate that could not call Roblox
/// while the configs surface itself went unchecked inside a crate that passed.
/// The endpoints are covered directly now, by
/// [`every_configs_endpoint_is_documented_in_the_spec`], which is what an
/// exemption should turn into.
const CRATES_WITHOUT_ENDPOINTS: &[(&str, &str)] = &[];

const CALLED_THROUGH_A_HELPER: &[(&str, &str, &str)] = &[];

/// Endpoints inside a family this workspace covers that it deliberately does
/// not call, each with the reason.
///
/// This is the counterpart of [`KNOWN_UNDOCUMENTED`] and works the same way: an
/// entry is a decision somebody made and can be argued with, where a silent
/// omission is a decision nobody recorded.
///
/// It stays short by construction. The scope is not curated here, it is read
/// off the code: an endpoint is only ever reported when the workspace already
/// calls something in the same family, so the hundreds of documented endpoints
/// in areas this tool has no business in (trading, private messages, avatar
/// customisation, localization tables) contribute nothing and need no entry.
const NOT_CALLED_ON_PURPOSE: &[(&str, &str, &str)] = &[
    (
        "https://apis.roblox.com",
        "/assets/v1/assets/{assetId}:archive",
        "Archives an asset. `rbx meta` uploads images for the experience's icon and \
         thumbnails and never removes one: a thumbnail taken off the list stays in the \
         owner's inventory, as it does from the Creator Hub.",
    ),
    (
        "https://apis.roblox.com",
        "/assets/v1/assets/{assetId}:restore",
        "Restores an archived asset. Same reason as `:archive`: nothing here archives.",
    ),
    (
        "https://apis.roblox.com",
        "/assets/v1/assets/{assetId}:multipartUpload",
        "Chunked upload of a new asset version. The images `rbx meta` uploads are a few \
         hundred kilobytes and go in one request; a place goes through `rbx place`.",
    ),
    (
        "https://apis.roblox.com",
        "/assets/v1/operations/{operationId}:multipartUpload",
        "Part of the chunked upload above, which nothing here uses.",
    ),
    (
        "https://apis.roblox.com",
        "/assets/v1/operations/{operationId}:multipartUploadChunkComplete",
        "Part of the chunked upload above, which nothing here uses.",
    ),
    (
        "https://apis.roblox.com",
        "/assets/v1/operations/{operationId}:multipartUploadComplete",
        "Part of the chunked upload above, which nothing here uses.",
    ),
    (
        "https://apis.roblox.com",
        "/assets/v1/assets/{assetId}/versions/{versionNumber}",
        "Metadata for one asset version. `rbx place` lists versions through the \
         sibling path and fetches the bytes of a chosen one through \
         `asset-delivery-api`, so the middle step has nothing to add: nothing \
         here asks a question that the listing has not already answered.",
    ),
    (
        "https://apis.roblox.com",
        "/cloud/v2/universes/{universe_id}:generateSpeechAsset",
        "Text to speech. Content creation, not deployment, and nothing else in \
         this tool generates assets.",
    ),
    (
        "https://apis.roblox.com",
        "/cloud/v2/universes/{universe_id}/data-stores/{data_store_id}",
        "One data store's metadata, and its delete. `rbx rtbf` lists the stores to \
         check templates against and never needs one on its own. Deleting a store \
         acts on live player data, which no declaration in a repository describes.",
    ),
    (
        "https://apis.roblox.com",
        "/cloud/v2/universes/{universe_id}/data-stores/{data_store_id}:undelete",
        "Restores a deleted store. Same reason: an operation on live data, not a \
         state a committed file declares.",
    ),
    (
        "https://apis.roblox.com",
        "/cloud/v2/universes/{universe_id}:publishMessage",
        "Pushes a message to running servers. Acts on a game while it runs, which \
         is out of scope for a tool that reconciles declared state.",
    ),
    (
        "https://apis.roblox.com",
        "/cloud/v2/universes/{universe_id}:restartServers",
        "Restarts every running server. Same reason as `:publishMessage`: an \
         operation on a live game, with no desired state a repository could hold.",
    ),
    (
        "https://apis.roblox.com",
        "/cloud/v2/universes/{universe_id}:translateText",
        "Machine translation of a string. Same reason: this tool moves and \
         configures what a project already has.",
    ),
];

fn declined(host: &str, path: &str) -> Option<&'static str> {
    let segments = normalise(path);
    NOT_CALLED_ON_PURPOSE
        .iter()
        .chain(CALLED_THROUGH_A_HELPER)
        .find(|(h, p, _)| *h == host && normalise(p) == segments)
        .map(|(_, _, reason)| *reason)
}
// ---------------------------------------------------------------------------
// The test
// ---------------------------------------------------------------------------

/// An endpoint we call that the spec does not describe: `(host, path, call sites)`.
type Missing<'a> = (String, String, &'a BTreeSet<(String, usize)>);

#[test]
fn every_endpoint_we_call_still_exists_in_the_roblox_spec() {
    let root = repo_root();
    let (index, provenance) = load_spec(&root);
    let sites = collect_call_sites(&root);

    let mut checked = 0usize;
    let mut skipped = 0usize;
    let mut missing: Vec<Missing<'_>> = Vec::new();

    for ((host, path), locations) in &sites {
        if is_known_undocumented(host, path).is_some() {
            skipped += 1;
            continue;
        }
        checked += 1;
        let key = (host.clone(), normalise(path));
        if !index.contains_key(&key) {
            missing.push((host.clone(), path.clone(), locations));
        }
    }

    assert!(
        checked + skipped >= MINIMUM_ENDPOINTS,
        "The drift check only extracted {} endpoint(s) from crates/, which is below the \
         floor of {}.\n\n\
         This almost certainly means extraction is broken, not that the codebase shrank: \
         a new way of building URLs was introduced that the extractor in {} does not \
         recognise, so it is now silently checking almost nothing.\n\
         Read the module docs in that file (\"What this deliberately does not check\") and \
         teach it the new shape. Do not simply lower the floor.",
        checked + skipped,
        MINIMUM_ENDPOINTS,
        file!(),
    );

    if !missing.is_empty() {
        let mut report = String::new();
        report.push_str(&format!(
            "\n\nRoblox Open Cloud API drift detected.\n\
             \n{} endpoint(s) this workspace calls are NOT present in the vendored OpenAPI \
             document.\nVendored spec: {}\n\n",
            missing.len(),
            provenance,
        ));

        for (host, path, locations) in &missing {
            report.push_str(&format!("  {host}{path}\n"));
            for (file, line) in locations.iter() {
                report.push_str(&format!("      called from {file}:{line}\n"));
            }
            // Offer near misses: same path shape on a different host, or the
            // same host with a similar path. This usually names the rename.
            let segments = normalise(path);
            let mut scored: Vec<(usize, usize, String)> = index
                .iter()
                .filter_map(|((h, s), spec_path)| {
                    if *s == segments && h != host {
                        // Same shape, different host: Roblox moved the service.
                        return Some((usize::MAX, usize::MAX, format!("{h}{spec_path}")));
                    }
                    if h != host || s.len() != segments.len() {
                        return None;
                    }
                    let prefix = s.iter().zip(&segments).take_while(|(a, b)| a == b).count();
                    let suffix = s
                        .iter()
                        .rev()
                        .zip(segments.iter().rev())
                        .take_while(|(a, b)| a == b)
                        .count();
                    // Two shared segments is the point where a suggestion
                    // stops being noise.
                    if prefix + suffix < 2 {
                        return None;
                    }
                    // Among equally-shaped candidates, prefer the one whose
                    // differing segments most resemble ours: that is what a
                    // rename looks like.
                    let similarity: usize = s
                        .iter()
                        .zip(&segments)
                        .filter(|(a, b)| a != b)
                        .map(|(a, b)| longest_common_substring(a, b))
                        .sum();
                    Some((prefix + suffix, similarity, format!("{h}{spec_path}")))
                })
                .collect();
            scored.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| b.1.cmp(&a.1))
                    .then_with(|| a.2.cmp(&b.2))
            });
            let mut hints: Vec<String> = scored.into_iter().map(|(_, _, h)| h).collect();
            hints.dedup();
            hints.truncate(5);
            if !hints.is_empty() {
                report.push_str("      did Roblox mean one of these?\n");
                for hint in hints {
                    report.push_str(&format!("        {hint}\n"));
                }
            }
            report.push('\n');
        }

        report.push_str(
            "What to do:\n\
             \n  1. Check whether Roblox MOVED this endpoint (a rename or a new version) or\n\
             \x20    REMOVED it. The upstream changelog and the paths listed above are the\n\
             \x20    fastest way to tell.\n\
             \n  2. If it moved, update the call site(s) named above to the new path, and the\n\
             \x20    response types with it: a moved endpoint often reshapes its payload, which\n\
             \x20    is what produces `Failed to parse response` for users.\n\
             \n  3. If it was removed with no replacement, the feature that depends on it is\n\
             \x20    broken for every user. Decide whether to drop it or move to a different API.\n\
             \n  4. If Roblox merely stopped DOCUMENTING an endpoint that still works, add it to\n\
             \x20    KNOWN_UNDOCUMENTED in this file with a one-line reason. Do that only after\n\
             \x20    confirming it still works: that list is how we admit we have no early\n\
             \x20    warning for something, not a way to silence this test.\n\
             \n  5. If the spec was just refreshed and you did not expect any of this, check\n\
             \x20    `git log -1 -- spec/openapi.json` and diff the two revisions of the paths\n\
             \x20    above before changing any code.\n",
        );

        panic!("{report}");
    }

    println!(
        "Checked {checked} endpoint(s) against {provenance}; \
         {skipped} known-undocumented endpoint(s) skipped."
    );
}

/// Every crate that can call Roblox must contribute at least one endpoint.
///
/// The floor in the test above is a workspace-wide total, which one crate
/// cannot move: a domain crate whose URLs the extractor does not recognise
/// drops out silently while the total stays comfortably above 35. This is the
/// per-crate version of the same guard, and it fails on the day a crate stops
/// being covered rather than months later during an audit.
///
/// Two ways out when it goes red, and only one of them is usually right:
/// teach the extractor the new shape (see the module docs), or admit in
/// `CRATES_WITHOUT_ENDPOINTS` that the crate genuinely calls nothing.
#[test]
fn every_crate_that_calls_roblox_contributes_an_endpoint() {
    let root = repo_root();
    let sites = collect_call_sites(&root);
    let counts = endpoints_per_crate(&sites);
    let http = http_crates(&root);

    assert!(
        !http.is_empty(),
        "no crate under {}/crates depends on reqwest, which cannot be true: the manifest scan \
         in http_crates() is broken, so this test is checking nothing.",
        root.display()
    );

    let exempt = |krate: &str| {
        SKIPPED_CRATES.iter().any(|(name, _)| *name == krate)
            || CRATES_WITHOUT_ENDPOINTS
                .iter()
                .any(|(name, _)| *name == krate)
    };

    let silent: Vec<&String> = http
        .iter()
        .filter(|krate| !exempt(krate))
        .filter(|krate| counts.get(krate.as_str()).copied().unwrap_or(0) == 0)
        .collect();

    assert!(
        silent.is_empty(),
        "these crates depend on the HTTP layer but contributed no endpoint to the drift \
         check, so nothing they call is verified against the Roblox spec:\n\n{}\n\n\
         The usual cause is a URL-building shape the extractor in {} does not recognise: \
         a helper that concatenates paths, a const table, a different formatting macro. \
         Read the module docs (\"The URL shapes it recognises\") and teach it the shape.\n\
         If the crate really calls no Roblox endpoint of its own, add it to \
         CRATES_WITHOUT_ENDPOINTS with the reason.",
        silent
            .iter()
            .map(|krate| format!("  crates/{krate}"))
            .collect::<Vec<_>>()
            .join("\n"),
        file!(),
    );

    // The other direction: an exemption that stopped being true is a lie in a
    // file whose whole job is to be trusted.
    let stale: Vec<&str> = CRATES_WITHOUT_ENDPOINTS
        .iter()
        .map(|(krate, _)| *krate)
        .filter(|krate| counts.get(*krate).copied().unwrap_or(0) > 0)
        .collect();

    assert!(
        stale.is_empty(),
        "these crates are listed in CRATES_WITHOUT_ENDPOINTS but do contribute endpoints \
         now: {}. Remove them from the list.",
        stale.join(", ")
    );

    let unknown: Vec<&str> = CRATES_WITHOUT_ENDPOINTS
        .iter()
        .map(|(krate, _)| *krate)
        .filter(|krate| !http.contains(*krate))
        .collect();

    assert!(
        unknown.is_empty(),
        "these crates are listed in CRATES_WITHOUT_ENDPOINTS but no longer depend on the HTTP \
         layer (renamed, deleted, or the dependency was dropped): {}. Remove them from the \
         list: an exemption for a crate that cannot call Roblox anyway hides nothing and \
         outlives the reason it was written.",
        unknown.join(", ")
    );

    println!(
        "{} crate(s) with an HTTP dependency, {} contributing endpoints, {} exempt.",
        http.len(),
        http.iter()
            .filter(|k| counts.contains_key(k.as_str()))
            .count(),
        http.iter().filter(|k| exempt(k)).count(),
    );
}

/// Every `KNOWN_UNDOCUMENTED` entry still describes a call the spec leaves
/// out, in both halves.
///
/// An entry exempts an endpoint from the check above, so a stale one is not a
/// harmless line. Matching no call site, it would exempt the endpoint again the
/// day a call to it comes back, for a reason nobody re-read. Naming a path the
/// spec documents again, it keeps a call that could be checked unchecked:
/// that is the worse half, because the endpoint looks covered and is not.
#[test]
fn every_known_undocumented_entry_is_called_and_still_undocumented() {
    let root = repo_root();
    let (index, provenance) = load_spec(&root);
    let sites = collect_call_sites(&root);
    let called: BTreeSet<(String, Vec<String>)> = sites
        .keys()
        .map(|(host, path)| (host.clone(), normalise(path)))
        .collect();

    let report = stale_known_undocumented(KNOWN_UNDOCUMENTED, &called, &index);

    assert!(
        report.is_empty(),
        "\n\n{} KNOWN_UNDOCUMENTED entry/entries no longer describe what they claim.\n\
         Vendored spec: {provenance}\n\n{}\n\n",
        report.len(),
        report.join("\n")
    );
}

/// The stale entries among `entries`, one sentence each saying which way it
/// went. Apart from the test so the guards can feed it made-up lists.
fn stale_known_undocumented(
    entries: &[(&str, &str, &str)],
    called: &BTreeSet<(String, Vec<String>)>,
    index: &SpecIndex,
) -> Vec<String> {
    let mut report = Vec::new();
    for (host, path, _) in entries {
        let key = ((*host).to_string(), normalise(path));
        if !called.contains(&key) {
            report.push(format!(
                "  {host}{path}\n    matches no call site any more. If the call was removed \
                 or moved to another path, delete the entry."
            ));
        }
        if let Some(documented) = index.get(&key) {
            report.push(format!(
                "  {host}{path}\n    is documented again, as {documented}. Delete the entry so \
                 the call is checked, and fix whatever that check then reports."
            ));
        }
    }
    report
}

mod known_undocumented_guards {
    use super::*;

    fn called(paths: &[(&str, &str)]) -> BTreeSet<(String, Vec<String>)> {
        paths
            .iter()
            .map(|(host, path)| ((*host).to_string(), normalise(path)))
            .collect()
    }

    fn index(paths: &[(&str, &str)]) -> SpecIndex {
        paths
            .iter()
            .map(|(host, path)| (((*host).to_string(), normalise(path)), (*path).to_string()))
            .collect()
    }

    const HOST: &str = "https://apis.roblox.com";

    #[test]
    fn an_entry_that_is_called_and_undocumented_is_kept() {
        let found = stale_known_undocumented(
            &[(HOST, "/legacy/v1/{}/thing", "why")],
            &called(&[(HOST, "/legacy/v1/{id}/thing")]),
            &index(&[(HOST, "/other/v1/thing")]),
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn an_entry_no_call_matches_is_reported() {
        let found = stale_known_undocumented(
            &[(HOST, "/legacy/v1/{}/thing", "why")],
            &called(&[]),
            &index(&[]),
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("matches no call site"), "{found:?}");
    }

    #[test]
    fn an_entry_the_spec_documents_again_is_reported_with_its_spec_path() {
        let found = stale_known_undocumented(
            &[(HOST, "/legacy/v1/{}/thing", "why")],
            &called(&[(HOST, "/legacy/v1/{id}/thing")]),
            &index(&[(HOST, "/legacy/v1/{thingId}/thing")]),
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("documented again"), "{found:?}");
        assert!(found[0].contains("{thingId}"), "{found:?}");
    }

    /// Host-aware like the check it guards: the same path documented on
    /// another host is not this endpoint.
    #[test]
    fn the_same_path_on_another_host_is_not_documentation() {
        let found = stale_known_undocumented(
            &[(HOST, "/v1/thing", "why")],
            &called(&[(HOST, "/v1/thing")]),
            &index(&[("https://games.roblox.com", "/v1/thing")]),
        );
        assert!(found.is_empty(), "{found:?}");
    }
}

/// The reason one of `KNOWN_UNDOCUMENTED`'s entries covers this call, if one
/// does.
///
/// Lives beside that list rather than with the extractor: it is a question
/// about a decision somebody wrote down, not about reading source.
fn is_known_undocumented(host: &str, path: &str) -> Option<&'static str> {
    let segments = normalise(path);
    KNOWN_UNDOCUMENTED
        .iter()
        .find(|(h, p, _)| *h == host && normalise(p) == segments)
        .map(|(_, _, reason)| *reason)
}
