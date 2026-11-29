//! The three `apply_*` paths, over HTTP against a mock server.
//!
//! These are the calls that create paid products on a real account, so the
//! tests are as much about what `sync` refuses to send as about what it sends:
//! nothing at all on `--dry-run`, no icon upload when the icon has not
//! changed, no metadata patch when only the icon has.
//!
//! Everything is driven through `run` rather than by calling `apply_*`
//! directly. That keeps the assertions pinned to observable behaviour: the
//! requests on the wire and the resulting lockfile, so they stay meaningful
//! when the dispatch behind them is reorganised.
//!
//! Moved out of `sync.rs` without a line of them changing, and moved here
//! rather than into `tests/`: driving `run` means building a `ShopCtx` with
//! `base_url` set, and that field is `cfg(test)` on a type in a private
//! module, so an integration test has no way to reach the mock server.

#![allow(clippy::unwrap_used)]

use super::*;
use crate::ctx::ShopCtx;
use rbx_core::GlobalFlags;
use serde_json::json;
use wiremock::matchers::{method, path as path_matcher};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const UNIVERSE: u64 = 66778899001;
const ENV: &str = "dev";

/// A 1×1 RGBA PNG. Icon uploads run the file through `image::load_from_memory`,
/// so the bytes have to decode; the diff hashes the file as it sits on disk,
/// so the content only has to be stable.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc, 0xcf, 0xc0, 0x50,
    0x0f, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xa9, 0x8c, 0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

// ── paths ──

fn pass_collection() -> String {
    format!("/game-passes/v1/universes/{UNIVERSE}/game-passes")
}
fn pass_item(id: u64) -> String {
    format!("{}/{id}", pass_collection())
}
fn badge_collection() -> String {
    format!("/legacy-badges/v1/universes/{UNIVERSE}/badges")
}
fn badge_item(id: u64) -> String {
    format!("/legacy-badges/v1/badges/{id}")
}
fn badge_icon(id: u64) -> String {
    format!("/legacy-publish/v1/badges/{id}/icon")
}
fn product_collection() -> String {
    format!("/developer-products/v2/universes/{UNIVERSE}/developer-products")
}
fn product_item(id: u64) -> String {
    format!("{}/{id}", product_collection())
}

// ── fixture ──

struct Shop {
    dir: tempfile::TempDir,
    /// Whether `sync` runs with `--overwrite-newer`.
    overwrite_newer: bool,
}

impl Shop {
    /// A shop directory holding `rbxshop.toml` and an `rbxplace.toml` that
    /// resolves `--env dev` to `UNIVERSE`.
    fn new(config: &str) -> Self {
        let shop = Self {
            dir: tempfile::tempdir().unwrap(),
            overwrite_newer: false,
        };
        std::fs::write(shop.config_path(), config).unwrap();
        std::fs::write(
            shop.places_path(),
            format!("[{ENV}]\nuniverse_id = {UNIVERSE}\n"),
        )
        .unwrap();
        shop
    }

    fn config_path(&self) -> std::path::PathBuf {
        self.dir.path().join("rbxshop.toml")
    }

    fn places_path(&self) -> std::path::PathBuf {
        self.dir.path().join("rbxplace.toml")
    }

    fn lock_path(&self) -> std::path::PathBuf {
        self.dir.path().join(crate::lockfile::LOCKFILE_NAME)
    }

    fn write_lock(&self, contents: &str) {
        std::fs::write(self.lock_path(), contents).unwrap();
    }

    /// Write an icon file and return the hash `sync` will compare against
    /// the lockfile.
    fn icon(&self, name: &str, bytes: &[u8]) -> String {
        std::fs::write(self.dir.path().join(name), bytes).unwrap();
        rbx_core::image::hash_bytes(bytes)
    }

    fn lock(&self) -> Lockfile {
        Lockfile::load(&self.lock_path()).unwrap()
    }

    fn env_lock(&self) -> EnvLock {
        self.lock().env(ENV).cloned().unwrap()
    }

    /// Roblox as the lockfile recorded it: the listings `sync` reads before it
    /// plans, answering with every locked resource exactly as it was recorded,
    /// and with nothing when there is no lockfile.
    ///
    /// Mounted by `sync_with`, after whatever the test mounted itself, and
    /// wiremock answers with the earliest match: a test that says what Roblox
    /// holds is answered by its own listing, and every other test gets the
    /// state in which nothing was changed on Roblox since the last sync.
    async fn mount_recorded(&self, server: &MockServer) {
        let recorded = if self.lock_path().exists() {
            self.lock().env(ENV).cloned().unwrap_or_default()
        } else {
            EnvLock::default()
        };

        let passes: Vec<serde_json::Value> = recorded.passes.values().map(listed_pass).collect();
        let products: Vec<serde_json::Value> =
            recorded.products.values().map(listed_product).collect();
        // The listing returns enabled badges only; a disabled one is read by
        // id.
        let mut badges = Vec::new();
        for badge in recorded.badges.values() {
            let body = json!({
                "id": badge.id,
                "name": badge.name,
                "description": badge.description,
                "enabled": badge.enabled,
                "iconImageId": badge.icon_asset_id,
            });
            if badge.enabled {
                badges.push(body);
            } else {
                mock(server, "GET", format!("/v1/badges/{}", badge.id), body).await;
            }
        }

        mount_existing(server, json!(passes), json!(badges), json!(products)).await;
    }

    async fn sync(&self, server: &MockServer, dry_run: bool) -> Result<()> {
        self.sync_only(server, dry_run, None).await
    }

    /// A sync that has been told the duplicate names are deliberate.
    async fn sync_allowing_duplicates(&self, server: &MockServer) -> Result<()> {
        self.sync_with(server, false, None, true).await
    }

    async fn sync_only(
        &self,
        server: &MockServer,
        dry_run: bool,
        only: Option<Vec<ResourceKind>>,
    ) -> Result<()> {
        self.sync_with(server, dry_run, only, false).await
    }

    async fn sync_with(
        &self,
        server: &MockServer,
        dry_run: bool,
        only: Option<Vec<ResourceKind>>,
        allow_duplicate_names: bool,
    ) -> Result<()> {
        let global = GlobalFlags {
            api_key: Some("test-key".into()),
            cookie: None,
            no_auto_cookie: true,
            auto_cookie: false,
            env: Some(ENV.into()),
            place: None,
            places: self.places_path(),
            universe_id: None,
            place_id: Vec::new(),
        };
        let ctx = ShopCtx {
            config: self.config_path(),
            global: &global,
            base_url: Some(server.uri()),
        };
        self.mount_recorded(server).await;
        run(
            &ctx,
            Options {
                dry_run,
                only,
                badge_cost: 0,
                yes: true,
                allow_duplicate_names,
                overwrite_newer: self.overwrite_newer,
                interactive: false,
            },
        )
        .await
    }
}

/// A pass as Roblox lists it, holding what `locked` recorded.
fn listed_pass(locked: &PassLock) -> serde_json::Value {
    let mut pass = json!({
        "gamePassId": locked.id,
        "name": locked.name,
        "isForSale": locked.for_sale,
    });
    if let Some(price) = locked.price {
        pass["priceInformation"] = json!({ "defaultPriceInRobux": price });
    }
    if let Some(description) = &locked.description {
        pass["description"] = json!(description);
    }
    if let Some(icon) = locked.icon_asset_id {
        pass["iconAssetId"] = json!(icon);
    }
    if let Some(managed) = locked.managed_pricing {
        pass["isManagedPricingEnabled"] = json!(managed);
    }
    if let Some(trial) = locked.trial {
        pass["isTrialEnabled"] = json!(trial);
    }
    pass
}

/// A developer product as Roblox lists it, holding what `locked` recorded.
fn listed_product(locked: &ProductLock) -> serde_json::Value {
    let mut product = json!({
        "productId": locked.id,
        "name": locked.name,
        "isForSale": locked.for_sale,
        "priceInformation": { "defaultPriceInRobux": locked.price },
    });
    if let Some(description) = &locked.description {
        product["description"] = json!(description);
    }
    if let Some(icon) = locked.icon_asset_id {
        product["iconImageAssetId"] = json!(icon);
    }
    if let Some(managed) = locked.managed_pricing {
        product["isManagedPricingEnabled"] = json!(managed);
    }
    product
}

// ── request inspection ──

async fn requests(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap()
}

fn is_mutating(r: &Request) -> bool {
    !matches!(r.method, wiremock::http::Method::GET)
}

fn body_of(r: &Request) -> String {
    String::from_utf8_lossy(&r.body).into_owned()
}

/// Read one text field out of a `multipart/form-data` body.
fn field(r: &Request, name: &str) -> Option<String> {
    let body = body_of(r);
    let needle = format!("name=\"{name}\"\r\n\r\n");
    let start = body.find(&needle)? + needle.len();
    let rest = &body[start..];
    Some(rest[..rest.find("\r\n")?].to_string())
}

/// Whether the request carries an image part. This is the assertion that
/// distinguishes "icon re-uploaded" from "icon left alone".
fn carries_an_icon(r: &Request) -> bool {
    body_of(r).contains("filename=\"icon.png\"")
}

fn only<'a>(reqs: &'a [Request], method: &str, path: &str) -> &'a Request {
    let matched: Vec<_> = reqs
        .iter()
        .filter(|r| r.method.as_str() == method && r.url.path() == path)
        .collect();
    assert_eq!(
        matched.len(),
        1,
        "expected exactly one {method} {path}, saw {:?}",
        reqs.iter()
            .map(|r| format!("{} {}", r.method.as_str(), r.url.path()))
            .collect::<Vec<_>>()
    );
    matched[0]
}

fn count(reqs: &[Request], method: &str, path: &str) -> usize {
    reqs.iter()
        .filter(|r| r.method.as_str() == method && r.url.path() == path)
        .count()
}

// ── mocks ──

async fn mock(server: &MockServer, m: &str, p: String, body: serde_json::Value) {
    Mock::given(method(m))
        .and(path_matcher(p))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

/// One config declaring one of each resource kind, none of them locked.
const ONE_OF_EACH: &str = r#"
[owner]
type = "user"
id = 1

[passes.VIP]
price = 499

[badges.Welcome]

[products.Coins]
price = 99
"#;

/// The listings `preflight` reads before any create, answering "nothing here
/// yet".
///
/// Every test that creates a resource needs these mounted: the guard lists the
/// experience before the first write, and an unmocked listing would 404 into a
/// failure that says nothing about what the test was checking. Mounted as
/// *empty* because that is the honest remote state for a fixture whose
/// resources do not exist yet: a test wanting the collision case mounts its
/// own non-empty listing instead.
async fn mount_no_existing(server: &MockServer) {
    mount_existing(server, json!([]), json!([]), json!([])).await;
}

/// The same three listings, answering with whatever the experience already
/// holds. The collision tests are the reason this takes arguments.
///
/// These are the read paths, which are not the write paths: a pass is created
/// at `.../game-passes` and listed at `.../game-passes/creator`, and badges
/// are created on the cloud host but listed on the badges host. Getting that
/// wrong produces a 404 that looks like a broken guard.
async fn mount_existing(
    server: &MockServer,
    passes: serde_json::Value,
    badges: serde_json::Value,
    products: serde_json::Value,
) {
    mock(
        server,
        "GET",
        format!("{}/creator", pass_collection()),
        json!({ "gamePasses": passes, "nextPageToken": "" }),
    )
    .await;
    mock(
        server,
        "GET",
        format!("/v1/universes/{UNIVERSE}/badges"),
        json!({ "data": badges, "nextPageCursor": "" }),
    )
    .await;
    mock(
        server,
        "GET",
        format!("{}/creator", product_collection()),
        json!({ "developerProducts": products, "nextPageToken": "" }),
    )
    .await;
}

/// Empty catalogues plus the three create endpoints: what a first sync of
/// `ONE_OF_EACH` needs to succeed.
async fn mount_creates(server: &MockServer) {
    mount_no_existing(server).await;
    mount_creates_only(server).await;
}

/// The create endpoints alone, for tests that mount their own non-empty
/// catalogues.
async fn mount_creates_only(server: &MockServer) {
    mock(
        server,
        "POST",
        pass_collection(),
        json!({ "gamePassId": 111, "name": "VIP" }),
    )
    .await;
    mock(
        server,
        "POST",
        badge_collection(),
        json!({ "id": 222, "name": "Welcome", "iconImageId": 888 }),
    )
    .await;
    mock(
        server,
        "POST",
        product_collection(),
        json!({ "productId": 333, "name": "Coins" }),
    )
    .await;
}

// ── the dry-run invariant ──

/// The invariant the whole command hangs on. A dry run reads what the real
/// run reads, so its plan is the real one, and sends nothing that changes
/// anything: no create endpoint is mounted, so a write would 404 and surface
/// as an error too, but the count is asserted directly, because "it happened
/// to fail" is not the property.
#[tokio::test]
async fn a_dry_run_changes_nothing_on_roblox_and_writes_no_lockfile() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;

    shop.sync(&server, true).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(
        reqs.iter().filter(|r| is_mutating(r)).count(),
        0,
        "a dry run must not write to Roblox"
    );
    assert!(
        !reqs.is_empty(),
        "a dry run lists Roblox, or its plan is not the real one"
    );
    assert!(
        !shop.lock_path().exists(),
        "a dry run must not write a lockfile"
    );
}

/// The name guard runs on the listing a dry run made, so a plan that says
/// "create" has already been compared with what exists, and the preview is
/// refused where the real run would be.
#[tokio::test]
async fn a_dry_run_is_stopped_by_a_name_that_already_exists() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_existing(
        &server,
        json!([{ "gamePassId": 111, "name": "VIP" }]),
        json!([]),
        json!([]),
    )
    .await;

    let err = shop.sync(&server, true).await.unwrap_err().to_string();

    assert!(err.contains("VIP"), "{err}");
    assert!(err.contains("111"), "{err}");
}

/// The control for the test above: the same fixture, applied for real,
/// does create all three. Without this, the dry-run assertion would also
/// pass on a plan that had nothing to do.
#[tokio::test]
async fn the_same_plan_applied_for_real_creates_all_three() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_creates(&server).await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "POST", &pass_collection()), 1);
    assert_eq!(count(&reqs, "POST", &badge_collection()), 1);
    assert_eq!(count(&reqs, "POST", &product_collection()), 1);

    let env = shop.env_lock();
    assert_eq!(env.universe_id, UNIVERSE);
    assert_eq!(env.passes["VIP"].id, 111);
    assert_eq!(env.badges["Welcome"].id, 222);
    assert_eq!(env.products["Coins"].id, 333);
}

/// `--only` narrows what is applied, not just what is printed.
#[tokio::test]
async fn only_passes_leaves_badges_and_products_untouched() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_creates(&server).await;

    shop.sync_only(&server, false, Some(vec![ResourceKind::Pass]))
        .await
        .unwrap();

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "POST", &pass_collection()), 1);
    assert_eq!(count(&reqs, "POST", &badge_collection()), 0);
    assert_eq!(count(&reqs, "POST", &product_collection()), 0);

    let env = shop.env_lock();
    assert!(env.passes.contains_key("VIP"));
    assert!(env.badges.is_empty());
    assert!(env.products.is_empty());
}

/// Nothing to do means nothing written, on Roblox or in the lockfile: with
/// Roblox holding what was recorded, the file is not even rewritten.
#[tokio::test]
async fn an_up_to_date_shop_writes_nothing() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
"#,
    );
    let lock_toml = format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.passes.VIP]\nid = 4242\nname = \"VIP\"\nprice = 499\n\
         for_sale = true\n"
    );
    shop.write_lock(&lock_toml);
    let server = MockServer::start().await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(reqs.iter().filter(|r| is_mutating(r)).count(), 0);
    assert_eq!(
        std::fs::read_to_string(shop.lock_path()).unwrap(),
        lock_toml,
        "an up-to-date sync leaves the lockfile byte-identical"
    );
}

// ── passes ──

#[tokio::test]
async fn creating_a_pass_sends_its_fields_and_records_the_returned_id() {
    let shop = Shop::new(
        r#"
[passes.VIP]
name = "VIP Pass"
price = 499
description = "all the perks"
icon = "vip.png"
"#,
    );
    let hash = shop.icon("vip.png", PNG);
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mock(
        &server,
        "POST",
        pass_collection(),
        json!({ "gamePassId": 111, "iconAssetId": 777 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let create = only(&reqs, "POST", &pass_collection());
    assert_eq!(field(create, "name").as_deref(), Some("VIP Pass"));
    assert_eq!(field(create, "price").as_deref(), Some("499"));
    assert_eq!(
        field(create, "description").as_deref(),
        Some("all the perks")
    );
    assert_eq!(field(create, "isForSale").as_deref(), Some("true"));
    assert!(carries_an_icon(create));

    let locked = &shop.env_lock().passes["VIP"];
    assert_eq!(locked.id, 111);
    assert_eq!(locked.name, "VIP Pass");
    assert_eq!(locked.price, Some(499));
    assert_eq!(locked.icon_asset_id, Some(777));
    // The hash of the file on disk, not of the re-encoded upload: the
    // next diff hashes the file, so anything else re-uploads forever.
    assert_eq!(locked.icon_hash.as_deref(), Some(hash.as_str()));
}

#[tokio::test]
async fn managed_pricing_sends_its_own_field() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
managed_pricing = true
"#,
    );
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mock(
        &server,
        "POST",
        pass_collection(),
        json!({ "gamePassId": 111, "isManagedPricingEnabled": true }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let create = only(&reqs, "POST", &pass_collection());
    assert_eq!(
        field(create, "isManagedPricingEnabled").as_deref(),
        Some("true")
    );

    // Taken from the response, which is what makes the lockfile a record of
    // remote state rather than of what was asked for.
    assert_eq!(shop.env_lock().passes["VIP"].managed_pricing, Some(true));
}

#[tokio::test]
async fn a_pass_that_states_no_pricing_sends_no_pricing_field() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
"#,
    );
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mock(
        &server,
        "POST",
        pass_collection(),
        json!({ "gamePassId": 111 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let create = only(&reqs, "POST", &pass_collection());
    // Roblox enables managed pricing on passes by itself. Sending the field
    // as false here would turn that off on every sync, which is what an
    // unstated config must not do.
    assert!(field(create, "isManagedPricingEnabled").is_none());
    // The same holds for a trial switched on from the Creator Dashboard.
    assert!(field(create, "isTrialEnabled").is_none());
}

#[tokio::test]
async fn a_trial_sends_its_own_field_even_off_sale() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
for_sale = false
trial = true
"#,
    );
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mock(
        &server,
        "POST",
        pass_collection(),
        json!({ "gamePassId": 111, "isTrialEnabled": true }),
    )
    .await;

    // Off sale with a trial asked for is a warning, not a refusal: the owner
    // may be taking the pass off sale for a while, and Roblox accepts it.
    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let create = only(&reqs, "POST", &pass_collection());
    assert_eq!(field(create, "isTrialEnabled").as_deref(), Some("true"));
    assert_eq!(field(create, "isForSale").as_deref(), Some("false"));
    assert_eq!(shop.env_lock().passes["VIP"].trial, Some(true));
}

/// Turning a trial on is one field, and the rest of the pass rides along
/// with nothing.
#[tokio::test]
async fn a_trial_change_sends_only_the_trial() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
trial = true
"#,
    );
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.passes.VIP]\nid = 4242\nname = \"VIP\"\nprice = 499\n\
         for_sale = true\ntrial = false\n"
    ));
    let server = MockServer::start().await;
    mock(
        &server,
        "PATCH",
        pass_item(4242),
        json!({ "gamePassId": 4242, "isTrialEnabled": true }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let patch = only(&reqs, "PATCH", &pass_item(4242));
    assert_eq!(field(patch, "isTrialEnabled").as_deref(), Some("true"));
    for untouched in ["price", "name", "isForSale", "isManagedPricingEnabled"] {
        assert_eq!(field(patch, untouched), None, "{untouched} did not change");
    }
    assert_eq!(shop.env_lock().passes["VIP"].trial, Some(true));
}

/// A key Roblox removed is refused, not ignored: this config asks for
/// regional pricing, and a sync that went ahead would not deliver it.
#[tokio::test]
async fn a_config_with_a_removed_key_is_refused_before_anything_is_sent() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
regional_pricing = true
"#,
    );
    let server = MockServer::start().await;

    let err = format!("{:#}", shop.sync(&server, false).await.unwrap_err());

    assert!(
        err.contains("[passes.VIP] regional_pricing"),
        "expected the removed key to be named, got: {err}"
    );
    assert!(requests(&server).await.is_empty());
}

#[tokio::test]
async fn updating_a_pass_patches_the_id_from_the_lockfile() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 999
"#,
    );
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.passes.VIP]\nid = 4242\nname = \"VIP\"\nprice = 499\n\
         for_sale = true\n"
    ));
    let server = MockServer::start().await;
    mock(
        &server,
        "PATCH",
        pass_item(4242),
        json!({ "gamePassId": 4242 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    // Never a create: an update that POSTs makes a second paid pass.
    assert_eq!(count(&reqs, "POST", &pass_collection()), 0);
    let patch = only(&reqs, "PATCH", &pass_item(4242));
    assert_eq!(field(patch, "price").as_deref(), Some("999"));

    let locked = &shop.env_lock().passes["VIP"];
    assert_eq!(locked.id, 4242, "the id must survive an update");
    assert_eq!(locked.price, Some(999));
}

/// A false negative on the icon hash re-uploads the same image on every
/// sync; the request either carries the file part or it does not.
#[tokio::test]
async fn an_unchanged_icon_is_not_re_uploaded() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 999
icon = "vip.png"
"#,
    );
    let hash = shop.icon("vip.png", PNG);
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.passes.VIP]\nid = 4242\nname = \"VIP\"\nprice = 499\n\
         icon_hash = \"{hash}\"\nfor_sale = true\n"
    ));
    let server = MockServer::start().await;
    mock(
        &server,
        "PATCH",
        pass_item(4242),
        json!({ "gamePassId": 4242 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let patch = only(&reqs, "PATCH", &pass_item(4242));
    assert_eq!(field(patch, "price").as_deref(), Some("999"));
    assert!(
        !carries_an_icon(patch),
        "the icon hash matched, so no image should be sent"
    );
    assert_eq!(
        shop.env_lock().passes["VIP"].icon_hash.as_deref(),
        Some(hash.as_str())
    );
}

/// The mirror image: a false positive leaves a stale icon live forever.
#[tokio::test]
async fn a_changed_icon_is_uploaded_and_rehashed() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
icon = "vip.png"
"#,
    );
    let hash = shop.icon("vip.png", PNG);
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.passes.VIP]\nid = 4242\nname = \"VIP\"\nprice = 499\n\
         icon_hash = \"stale\"\nfor_sale = true\n"
    ));
    let server = MockServer::start().await;
    mock(
        &server,
        "PATCH",
        pass_item(4242),
        json!({ "gamePassId": 4242, "iconAssetId": 777 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert!(carries_an_icon(only(&reqs, "PATCH", &pass_item(4242))));

    let locked = &shop.env_lock().passes["VIP"];
    assert_eq!(locked.icon_hash.as_deref(), Some(hash.as_str()));
    assert_eq!(locked.icon_asset_id, Some(777));
}

/// A refused create must not leave a half-written entry behind: the id
/// would be wrong or absent, and the next sync would create a second one.
#[tokio::test]
async fn a_refused_create_fails_without_locking_the_resource() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
"#,
    );
    let server = MockServer::start().await;
    // Mounted so the run reaches the create and fails there. Without it the
    // preflight listing would 404 first, and the test would pass on the wrong
    // error.
    mount_no_existing(&server).await;
    Mock::given(method("POST"))
        .and(path_matcher(pass_collection()))
        .respond_with(ResponseTemplate::new(403).set_body_string("no scope"))
        .mount(&server)
        .await;

    assert!(shop.sync(&server, false).await.is_err());
    assert!(
        !shop.lock_path().exists(),
        "a failed create must not be recorded"
    );
}

// ── badges ──

/// The payment source is a 1/2 enum for user/group. Sending the wrong one
/// bills the wrong account.
#[tokio::test]
async fn creating_a_badge_derives_the_payment_source_from_the_owner() {
    let shop = Shop::new(
        r#"
[owner]
type = "group"
id = 7

[badges.Welcome]
description = "first login"
icon = "welcome.png"
"#,
    );
    let hash = shop.icon("welcome.png", PNG);
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mock(
        &server,
        "POST",
        badge_collection(),
        json!({ "id": 222, "iconImageId": 888 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let create = only(&reqs, "POST", &badge_collection());
    assert_eq!(field(create, "paymentSourceType").as_deref(), Some("2"));
    assert_eq!(field(create, "expectedCost").as_deref(), Some("0"));
    assert_eq!(field(create, "name").as_deref(), Some("Welcome"));
    assert!(carries_an_icon(create));

    let locked = &shop.env_lock().badges["Welcome"];
    assert_eq!(locked.id, 222);
    assert_eq!(locked.icon_asset_id, Some(888));
    assert_eq!(locked.icon_hash.as_deref(), Some(hash.as_str()));
}

/// Badge metadata and badge icons are two different endpoints. A metadata
/// change must not drag the icon along.
#[tokio::test]
async fn a_badge_metadata_change_does_not_touch_the_icon_endpoint() {
    let shop = Shop::new(
        r#"
[badges.Welcome]
description = "first login"
enabled = false
icon = "welcome.png"
"#,
    );
    let hash = shop.icon("welcome.png", PNG);
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.badges.Welcome]\nid = 555\nname = \"Welcome\"\nenabled = true\n\
         icon_hash = \"{hash}\"\n"
    ));
    let server = MockServer::start().await;
    mock(&server, "PATCH", badge_item(555), json!({ "id": 555 })).await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let patch = only(&reqs, "PATCH", &badge_item(555));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&body_of(patch)).unwrap(),
        json!({ "name": "Welcome", "description": "first login", "enabled": false })
    );
    assert_eq!(count(&reqs, "POST", &badge_icon(555)), 0);
}

/// And the reverse: an icon-only change must not send a metadata patch,
/// which would rewrite name/description from the config for no reason.
#[tokio::test]
async fn a_badge_icon_change_does_not_send_a_metadata_patch() {
    let shop = Shop::new(
        r#"
[badges.Welcome]
icon = "welcome.png"
"#,
    );
    let hash = shop.icon("welcome.png", PNG);
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.badges.Welcome]\nid = 555\nname = \"Welcome\"\nenabled = true\n\
         icon_hash = \"stale\"\n"
    ));
    let server = MockServer::start().await;
    mock(&server, "POST", badge_icon(555), json!({ "targetId": 999 })).await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "PATCH", &badge_item(555)), 0);
    assert!(carries_an_icon(only(&reqs, "POST", &badge_icon(555))));

    let locked = &shop.env_lock().badges["Welcome"];
    assert_eq!(locked.icon_asset_id, Some(999));
    assert_eq!(locked.icon_hash.as_deref(), Some(hash.as_str()));
}

// ── products ──

#[tokio::test]
async fn creating_a_product_sends_its_price_and_records_the_returned_id() {
    let shop = Shop::new(
        r#"
[products.Coins]
name = "100 Coins"
price = 99
description = "a pile"
"#,
    );
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mock(
        &server,
        "POST",
        product_collection(),
        json!({ "productId": 333, "iconImageAssetId": 666 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let create = only(&reqs, "POST", &product_collection());
    assert_eq!(field(create, "name").as_deref(), Some("100 Coins"));
    assert_eq!(field(create, "price").as_deref(), Some("99"));
    assert_eq!(field(create, "description").as_deref(), Some("a pile"));
    assert!(!carries_an_icon(create));

    let locked = &shop.env_lock().products["Coins"];
    assert_eq!(locked.id, 333);
    assert_eq!(locked.price, 99);
    assert_eq!(locked.icon_asset_id, Some(666));
    assert!(locked.icon_hash.is_none());
}

#[tokio::test]
async fn updating_a_product_patches_the_id_from_the_lockfile() {
    let shop = Shop::new(
        r#"
[products.Coins]
price = 199
"#,
    );
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.products.Coins]\nid = 3131\nname = \"Coins\"\nprice = 99\n\
         for_sale = true\n"
    ));
    let server = MockServer::start().await;
    mock(
        &server,
        "PATCH",
        product_item(3131),
        json!({ "productId": 3131 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "POST", &product_collection()), 0);
    let patch = only(&reqs, "PATCH", &product_item(3131));
    assert_eq!(field(patch, "price").as_deref(), Some("199"));

    let locked = &shop.env_lock().products["Coins"];
    assert_eq!(locked.id, 3131);
    assert_eq!(locked.price, 199);
}

/// Off sale in one patch that carries `isForSale=false`, and no other write
/// before it.
#[tokio::test]
async fn taking_a_product_off_sale_sends_one_patch() {
    let shop = Shop::new(
        r#"
[products.Coins]
price = 99
for_sale = false
"#,
    );
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.products.Coins]\nid = 3131\nname = \"Coins\"\nprice = 99\n\
         for_sale = true\n"
    ));
    let server = MockServer::start().await;
    mock(
        &server,
        "PATCH",
        product_item(3131),
        json!({ "productId": 3131 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let patch = only(&reqs, "PATCH", &product_item(3131));
    assert_eq!(field(patch, "isForSale").as_deref(), Some("false"));

    assert!(!shop.env_lock().products["Coins"].for_sale);
}

// ── an update sends what changed and nothing else ──

/// An update sends the fields the plan changes, and those alone: a field
/// that was not compared, or that Roblox reported unfaithfully, must not ride
/// along and be rewritten because something else about the pass changed.
#[tokio::test]
async fn a_pass_description_change_sends_only_the_description() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
description = "Now with a hat"
"#,
    );
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.passes.VIP]\nid = 4242\nname = \"VIP\"\nprice = 499\n\
         for_sale = true\n"
    ));
    let server = MockServer::start().await;
    mock(
        &server,
        "PATCH",
        pass_item(4242),
        json!({ "gamePassId": 4242 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let patch = only(&reqs, "PATCH", &pass_item(4242));
    assert_eq!(
        field(patch, "description").as_deref(),
        Some("Now with a hat")
    );
    for untouched in [
        "price",
        "name",
        "isForSale",
        "isManagedPricingEnabled",
        "isTrialEnabled",
    ] {
        assert_eq!(field(patch, untouched), None, "{untouched} did not change");
    }
}

#[tokio::test]
async fn a_product_description_change_sends_only_the_description() {
    let shop = Shop::new(
        r#"
[products.Coins]
price = 99
description = "A bag of coins"
"#,
    );
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.products.Coins]\nid = 3131\nname = \"Coins\"\nprice = 99\n\
         for_sale = true\n"
    ));
    let server = MockServer::start().await;
    mock(
        &server,
        "PATCH",
        product_item(3131),
        json!({ "productId": 3131 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let patch = only(&reqs, "PATCH", &product_item(3131));
    assert_eq!(
        field(patch, "description").as_deref(),
        Some("A bag of coins")
    );
    for untouched in ["price", "name", "isForSale", "isManagedPricingEnabled"] {
        assert_eq!(field(patch, untouched), None, "{untouched} did not change");
    }
}

/// A product already off sale is not sent `isForSale` again by an update
/// about something else.
#[tokio::test]
async fn updating_a_product_already_off_sale_sends_one_patch() {
    let shop = Shop::new(
        r#"
[products.Coins]
price = 99
for_sale = false
description = "Retired"
"#,
    );
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.products.Coins]\nid = 3131\nname = \"Coins\"\nprice = 99\n\
         for_sale = false\n"
    ));
    let server = MockServer::start().await;
    mock(
        &server,
        "PATCH",
        product_item(3131),
        json!({ "productId": 3131 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let patch = only(&reqs, "PATCH", &product_item(3131));
    assert_eq!(field(patch, "isForSale"), None);
    assert_eq!(field(patch, "description").as_deref(), Some("Retired"));
}

/// Back on sale, the price goes with `isForSale`, even though the price
/// itself did not change.
#[tokio::test]
async fn a_pass_put_back_on_sale_sends_its_price() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
"#,
    );
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.passes.VIP]\nid = 4242\nname = \"VIP\"\nprice = 499\n\
         for_sale = false\n"
    ));
    let server = MockServer::start().await;
    mock(
        &server,
        "PATCH",
        pass_item(4242),
        json!({ "gamePassId": 4242 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let patch = only(&reqs, "PATCH", &pass_item(4242));
    assert_eq!(field(patch, "isForSale").as_deref(), Some("true"));
    assert_eq!(field(patch, "price").as_deref(), Some("499"));
    assert_eq!(field(patch, "name"), None);
}

/// Every request `sync` makes is authenticated; an unauthenticated one
/// would 401 in production and read here as a mock-shape problem.
#[tokio::test]
async fn every_mutating_request_carries_the_api_key() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_creates(&server).await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert!(!reqs.is_empty());
    for r in reqs.iter().filter(|r| is_mutating(r)) {
        assert_eq!(
            r.headers.get("x-api-key").map(|v| v.to_str().unwrap()),
            Some("test-key"),
            "{} {} went out unauthenticated",
            r.method.as_str(),
            r.url.path()
        );
    }
}

// ── the duplicate guard ──

/// The scenario the guard exists for. The lockfile was never committed, so the
/// plan says "create"; Roblox says the pass is already there. Creating it
/// again would mint a second paid product that cannot be deleted.
#[tokio::test]
async fn a_pass_that_already_exists_remotely_stops_the_sync() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_existing(
        &server,
        json!([{ "gamePassId": 111, "name": "VIP" }]),
        json!([]),
        json!([]),
    )
    .await;
    mount_creates_only(&server).await;

    let err = shop.sync(&server, false).await.unwrap_err().to_string();
    assert!(err.contains("VIP"), "{err}");
    assert!(err.contains("111"), "{err}");

    let reqs = requests(&server).await;
    assert_eq!(
        reqs.iter().filter(|r| is_mutating(r)).count(),
        0,
        "the guard must stop the run before anything is written"
    );
    assert!(
        !shop.lock_path().exists(),
        "a refused sync must not write a lockfile"
    );
}

/// The guard stops the whole run, not just the colliding resource. A partial
/// sync would leave the lockfile describing an env that was half applied,
/// which is harder to reason about than one that was not touched.
#[tokio::test]
async fn one_collision_stops_the_other_kinds_too() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_existing(
        &server,
        json!([]),
        json!([{ "id": 222, "name": "Welcome" }]),
        json!([]),
    )
    .await;
    mount_creates_only(&server).await;

    assert!(shop.sync(&server, false).await.is_err());

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "POST", &pass_collection()), 0);
    assert_eq!(count(&reqs, "POST", &product_collection()), 0);
}

/// The escape hatch, for the developer who really does want a second resource
/// by the same name.
#[tokio::test]
async fn allow_duplicate_names_creates_anyway() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_existing(
        &server,
        json!([{ "gamePassId": 111, "name": "VIP" }]),
        json!([]),
        json!([]),
    )
    .await;
    mount_creates_only(&server).await;

    shop.sync_allowing_duplicates(&server).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "POST", &pass_collection()), 1);
    assert_eq!(shop.env_lock().passes["VIP"].id, 111);
}

/// The pass exists on Roblox by now. Recording it as id 0 would point every
/// later sync at nothing, so the run stops with no entry and says what to do.
#[tokio::test]
async fn a_create_reply_without_an_id_is_not_recorded_as_zero() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
"#,
    );
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mock(&server, "POST", pass_collection(), json!({})).await;

    let err = shop.sync(&server, false).await.unwrap_err();

    let shown = format!("{err:#}");
    assert!(shown.contains("carried no id"), "{shown}");
    assert!(shown.contains("rbx shop pull"), "{shown}");
    let lock = std::fs::read_to_string(shop.dir.path().join(crate::lockfile::LOCKFILE_NAME))
        .unwrap_or_default();
    assert!(!lock.contains("VIP"), "{lock}");
}

/// A reply that does not parse comes after a create that succeeded, and the
/// message has to say that rather than read like a failed request.
#[tokio::test]
async fn an_unreadable_create_reply_says_the_resource_exists() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
"#,
    );
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    Mock::given(method("POST"))
        .and(path_matcher(pass_collection()))
        .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
        .mount(&server)
        .await;

    let err = shop.sync(&server, false).await.unwrap_err();

    let shown = format!("{err:#}");
    assert!(shown.contains("accepted the new pass"), "{shown}");
    assert!(shown.contains("rbx shop pull"), "{shown}");
}

/// An env repointed at another universe, with nothing in the plan to do. The
/// old sync called this up to date and rewrote the recorded universe, which left
/// the old ids reading as the new universe's for good.
#[tokio::test]
async fn a_lockfile_recorded_for_another_universe_is_refused_and_left_alone() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 499
"#,
    );
    let recorded = format!(
        "version = {}\n\n[envs.{ENV}]\nuniverse_id = 11223344\n\n[envs.{ENV}.passes.VIP]\nid = 555\nname = \"VIP\"\nprice = 499\nfor_sale = true\n",
        crate::lockfile::LOCKFILE_VERSION
    );
    shop.write_lock(&recorded);
    let server = MockServer::start().await;

    let err = shop.sync(&server, false).await.unwrap_err().to_string();

    assert!(err.contains("11223344"), "{err}");
    assert!(err.contains("rbx shop pull"), "{err}");
    assert!(requests(&server).await.is_empty(), "nothing may be sent");
    assert_eq!(shop.env_lock().universe_id, 11223344);
}

fn badge_quota() -> String {
    format!("/v1/universes/{UNIVERSE}/free-badges-quota")
}

/// The point of the check: passes are applied before badges, so without it the
/// pass below would exist by the time Roblox refused the badge.
#[tokio::test]
async fn a_badge_quota_shortfall_stops_the_sync_before_any_write() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mount_creates_only(&server).await;
    mock(&server, "GET", badge_quota(), json!(0)).await;

    let err = shop.sync(&server, false).await.unwrap_err().to_string();

    assert!(err.contains("1 badge(s)"), "{err}");
    assert!(err.contains("0 free"), "{err}");
    assert!(err.contains("--only passes,products"), "{err}");
    let reqs = requests(&server).await;
    assert!(!reqs.iter().any(is_mutating), "nothing may be written");
}

#[tokio::test]
async fn a_quota_covering_the_badges_lets_the_sync_through() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mount_creates_only(&server).await;
    mock(&server, "GET", badge_quota(), json!(1)).await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "POST", &badge_collection()), 1);
}

/// A quota nobody could read is not a quota of zero. Unmocked here, so the
/// read gets a 404, and Roblox remains the one to refuse a create past it.
#[tokio::test]
async fn an_unreadable_quota_does_not_stop_the_sync() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mount_creates_only(&server).await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "GET", &badge_quota()), 1);
    assert_eq!(count(&reqs, "POST", &badge_collection()), 1);
}

/// `--only` leaves badges out, so the sync creates none and has no reason to
/// ask, and this is the route the refusal itself recommends.
#[tokio::test]
async fn a_sync_leaving_badges_out_does_not_read_the_quota() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mount_creates_only(&server).await;
    mock(&server, "GET", badge_quota(), json!(0)).await;

    shop.sync_only(
        &server,
        false,
        Some(vec![ResourceKind::Pass, ResourceKind::Product]),
    )
    .await
    .unwrap();

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "GET", &badge_quota()), 0);
    assert_eq!(count(&reqs, "POST", &pass_collection()), 1);
}

/// `--only passes` lists passes alone. Each listing needs its own read scope,
/// and a key narrowed to one kind must not be asked for the scopes of the
/// others.
#[tokio::test]
async fn a_sync_narrowed_to_one_kind_lists_that_kind_alone() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 999
"#,
    );
    shop.write_lock(&format!(
        r#"
version = 2
[envs.{ENV}]
universe_id = {UNIVERSE}
[envs.{ENV}.passes.VIP]
id = 111
name = "VIP"
price = 499
"#
    ));
    let server = MockServer::start().await;
    mock(
        &server,
        "PATCH",
        pass_item(111),
        json!({ "gamePassId": 111 }),
    )
    .await;

    shop.sync_only(&server, false, Some(vec![ResourceKind::Pass]))
        .await
        .unwrap();

    let reqs = requests(&server).await;
    let read: Vec<String> = reqs
        .iter()
        .filter(|r| !is_mutating(r))
        .map(|r| r.url.path().to_string())
        .collect();
    assert_eq!(read, vec![format!("{}/creator", pass_collection())]);
    assert_eq!(count(&reqs, "PATCH", &pass_item(111)), 1);
}

// ── Roblox changed outside the repository ──

const VIP_AT_499: &str = r#"
[passes.VIP]
price = 499
"#;

/// A lockfile recording the pass `VIP_AT_499` declares, as last synced.
fn vip_locked_at_499() -> String {
    format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.passes.VIP]\nid = 4242\nname = \"VIP\"\nprice = 499\n\
         for_sale = true\n"
    )
}

/// The passes listing alone holding `passes`, with no badge and no product.
async fn mount_passes(server: &MockServer, passes: serde_json::Value) {
    mount_existing(server, passes, json!([]), json!([])).await;
}

/// The report that started this: a price edited on the Creator Dashboard, the
/// two local files in agreement, and `sync` answering "everything is up to
/// date". The run is refused before anything is sent or recorded, and names
/// both ways out.
#[tokio::test]
async fn a_price_edited_on_roblox_stops_the_sync_and_names_both_ways_out() {
    let shop = Shop::new(VIP_AT_499);
    shop.write_lock(&vip_locked_at_499());
    let server = MockServer::start().await;
    mount_passes(
        &server,
        json!([{
            "gamePassId": 4242, "name": "VIP", "isForSale": true,
            "priceInformation": { "defaultPriceInRobux": 599 }
        }]),
    )
    .await;

    let err = shop.sync(&server, false).await.unwrap_err().to_string();

    assert!(
        err.contains("pass 'VIP' price: lockfile 499, Roblox 599"),
        "names the value: {err}"
    );
    assert!(
        err.contains("`rbx shop pull --env dev`"),
        "names the way to keep it: {err}"
    );
    assert!(
        err.contains("--overwrite-newer"),
        "names the way to replace it: {err}"
    );
    let reqs = requests(&server).await;
    assert_eq!(reqs.iter().filter(|r| is_mutating(r)).count(), 0);
    assert_eq!(
        std::fs::read_to_string(shop.lock_path()).unwrap(),
        vip_locked_at_499(),
        "a refused run records nothing"
    );
}

/// A preview must not show a plan the real run refuses.
#[tokio::test]
async fn a_dry_run_is_refused_the_same_way() {
    let shop = Shop::new(VIP_AT_499);
    shop.write_lock(&vip_locked_at_499());
    let server = MockServer::start().await;
    mount_passes(
        &server,
        json!([{
            "gamePassId": 4242, "name": "VIP", "isForSale": true,
            "priceInformation": { "defaultPriceInRobux": 599 }
        }]),
    )
    .await;

    let err = shop.sync(&server, true).await.unwrap_err().to_string();

    assert!(err.contains("--overwrite-newer"), "{err}");
}

/// Asked for, the repository's price is put back, and that field alone is
/// sent.
#[tokio::test]
async fn overwrite_newer_puts_the_repository_value_back() {
    let mut shop = Shop::new(VIP_AT_499);
    shop.overwrite_newer = true;
    shop.write_lock(&vip_locked_at_499());
    let server = MockServer::start().await;
    mount_passes(
        &server,
        json!([{
            "gamePassId": 4242, "name": "VIP", "isForSale": true,
            "priceInformation": { "defaultPriceInRobux": 599 }
        }]),
    )
    .await;
    mock(
        &server,
        "PATCH",
        pass_item(4242),
        json!({ "gamePassId": 4242 }),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    let patch = only(&reqs, "PATCH", &pass_item(4242));
    assert_eq!(field(patch, "price").as_deref(), Some("499"));
    assert_eq!(field(patch, "name"), None);
    assert_eq!(shop.env_lock().passes["VIP"].price, Some(499));
}

/// The case that costs money to get wrong: a pass taken off sale by hand, in
/// a hurry, on the Creator Dashboard. The next sync must not put it back on
/// sale because the config still says so.
#[tokio::test]
async fn a_pass_taken_off_sale_on_roblox_is_not_put_back_on_sale_unasked() {
    let shop = Shop::new(VIP_AT_499);
    shop.write_lock(&vip_locked_at_499());
    let server = MockServer::start().await;
    mount_passes(
        &server,
        json!([{
            "gamePassId": 4242, "name": "VIP", "isForSale": false,
            "priceInformation": { "defaultPriceInRobux": 499 }
        }]),
    )
    .await;

    let err = shop.sync(&server, false).await.unwrap_err().to_string();

    assert!(
        err.contains("pass 'VIP' for_sale: lockfile true, Roblox false"),
        "{err}"
    );
    let reqs = requests(&server).await;
    assert_eq!(reqs.iter().filter(|r| is_mutating(r)).count(), 0);
}

/// A resource is the one its id says it is. Renamed on Roblox, it is reported
/// under the config's key and never planned as a second resource to create.
#[tokio::test]
async fn a_resource_renamed_on_roblox_is_reported_under_its_key() {
    let shop = Shop::new(VIP_AT_499);
    shop.write_lock(&vip_locked_at_499());
    let server = MockServer::start().await;
    mount_passes(
        &server,
        json!([{
            "gamePassId": 4242, "name": "VIP Gold", "isForSale": true,
            "priceInformation": { "defaultPriceInRobux": 499 }
        }]),
    )
    .await;
    mount_creates_only(&server).await;

    let err = shop.sync(&server, false).await.unwrap_err().to_string();

    assert!(
        err.contains(r#"pass 'VIP' name: lockfile "VIP", Roblox "VIP Gold""#),
        "{err}"
    );
    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "POST", &pass_collection()), 0);
}

/// Roblox already holds the price the config now asks for, and the lockfile
/// is behind. Nothing is sent, and the lockfile catches up, or `check` would
/// go on reporting a change no sync could apply.
#[tokio::test]
async fn roblox_already_holding_what_the_config_asks_updates_the_lockfile_alone() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 999
"#,
    );
    shop.write_lock(&vip_locked_at_499());
    let server = MockServer::start().await;
    mount_passes(
        &server,
        json!([{
            "gamePassId": 4242, "name": "VIP", "isForSale": true,
            "priceInformation": { "defaultPriceInRobux": 999 }
        }]),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(reqs.iter().filter(|r| is_mutating(r)).count(), 0);
    assert_eq!(shop.env_lock().passes["VIP"].price, Some(999));
}

/// The same finding on a dry run is shown and not recorded.
#[tokio::test]
async fn a_dry_run_never_brings_the_lockfile_up_to_date() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 999
"#,
    );
    shop.write_lock(&vip_locked_at_499());
    let server = MockServer::start().await;
    mount_passes(
        &server,
        json!([{
            "gamePassId": 4242, "name": "VIP", "isForSale": true,
            "priceInformation": { "defaultPriceInRobux": 999 }
        }]),
    )
    .await;

    shop.sync(&server, true).await.unwrap();

    assert_eq!(
        std::fs::read_to_string(shop.lock_path()).unwrap(),
        vip_locked_at_499()
    );
}

/// A pass made by hand on Roblox, tracked by no entry: nothing is sent for
/// it and nothing is recorded, so the run is the no-op it would be without
/// it.
#[tokio::test]
async fn a_resource_made_by_hand_on_roblox_is_left_alone() {
    let shop = Shop::new(VIP_AT_499);
    shop.write_lock(&vip_locked_at_499());
    let server = MockServer::start().await;
    mount_passes(
        &server,
        json!([
            {
                "gamePassId": 4242, "name": "VIP", "isForSale": true,
                "priceInformation": { "defaultPriceInRobux": 499 }
            },
            {
                "gamePassId": 9, "name": "Made by hand", "isForSale": true,
                "priceInformation": { "defaultPriceInRobux": 25 }
            }
        ]),
    )
    .await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(reqs.iter().filter(|r| is_mutating(r)).count(), 0);
    assert_eq!(
        std::fs::read_to_string(shop.lock_path()).unwrap(),
        vip_locked_at_499()
    );
}

/// A pass the lockfile tracks and Roblox stopped listing keeps its entry.
/// Dropped, the plan would create a second pass, which cannot be deleted.
#[tokio::test]
async fn a_tracked_resource_roblox_does_not_list_is_never_created_again() {
    let shop = Shop::new(VIP_AT_499);
    shop.write_lock(&vip_locked_at_499());
    let server = MockServer::start().await;
    mount_no_existing(&server).await;
    mount_creates_only(&server).await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "POST", &pass_collection()), 0);
    assert_eq!(shop.env_lock().passes["VIP"].id, 4242);
}

/// Roblox lists products without `storePageEnabled`. A lockfile from before
/// it was dropped still records `store_page = true` for a product on sale, and
/// that must not read as a change: it once planned the same update forever.
#[tokio::test]
async fn a_product_on_sale_with_a_recorded_store_page_is_up_to_date() {
    let shop = Shop::new(
        r#"
[products.Coins]
price = 99
"#,
    );
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.products.Coins]\nid = 3131\nname = \"Coins\"\nprice = 99\n\
         for_sale = true\nregional_pricing = false\nstore_page = true\n"
    ));
    let server = MockServer::start().await;

    shop.sync(&server, false).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(reqs.iter().filter(|r| is_mutating(r)).count(), 0);
}

/// One env changed on Roblox refuses the whole run, before the env that is
/// fine gets written: a run that applied `dev` and then refused `prod` is the
/// half-applied run the planning pass exists to prevent.
#[tokio::test]
async fn one_env_changed_on_roblox_refuses_the_whole_run() {
    const PROD: u64 = 66778899002;
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 999
"#,
    );
    std::fs::write(
        shop.places_path(),
        format!("[{ENV}]\nuniverse_id = {UNIVERSE}\n\n[prod]\nuniverse_id = {PROD}\n"),
    )
    .unwrap();
    shop.write_lock(&format!(
        "version = 2\n\n[envs.{ENV}]\nuniverse_id = {UNIVERSE}\n\n\
         [envs.{ENV}.passes.VIP]\nid = 4242\nname = \"VIP\"\nprice = 499\n\
         for_sale = true\n\n\
         [envs.prod]\nuniverse_id = {PROD}\n\n\
         [envs.prod.passes.VIP]\nid = 5252\nname = \"VIP\"\nprice = 499\n\
         for_sale = true\n"
    ));
    let server = MockServer::start().await;
    // `dev` holds what was recorded, so its plan is the config's own change.
    // `prod` had its price edited on Roblox.
    for (universe, id, price) in [(UNIVERSE, 4242, 499), (PROD, 5252, 599)] {
        mock(
            &server,
            "GET",
            format!("/game-passes/v1/universes/{universe}/game-passes/creator"),
            json!({ "gamePasses": [{
                "gamePassId": id, "name": "VIP", "isForSale": true,
                "priceInformation": { "defaultPriceInRobux": price }
            }], "nextPageToken": "" }),
        )
        .await;
        mock(
            &server,
            "GET",
            format!("/v1/universes/{universe}/badges"),
            json!({ "data": [], "nextPageCursor": "" }),
        )
        .await;
        mock(
            &server,
            "GET",
            format!("/developer-products/v2/universes/{universe}/developer-products/creator"),
            json!({ "developerProducts": [], "nextPageToken": "" }),
        )
        .await;
    }
    mock(
        &server,
        "PATCH",
        pass_item(4242),
        json!({ "gamePassId": 4242 }),
    )
    .await;

    let global = GlobalFlags {
        api_key: Some("test-key".into()),
        cookie: None,
        no_auto_cookie: true,
        auto_cookie: false,
        env: Some("all".into()),
        place: None,
        places: shop.places_path(),
        universe_id: None,
        place_id: Vec::new(),
    };
    let ctx = ShopCtx {
        config: shop.config_path(),
        global: &global,
        base_url: Some(server.uri()),
    };
    let err = run(
        &ctx,
        Options {
            yes: true,
            ..Options::default()
        },
    )
    .await
    .unwrap_err()
    .to_string();

    assert!(err.contains("[prod]"), "{err}");
    assert!(!err.contains("[dev]"), "only the env that changed: {err}");
    let reqs = requests(&server).await;
    assert_eq!(
        reqs.iter().filter(|r| is_mutating(r)).count(),
        0,
        "dev must not be written when prod refuses"
    );
}

// ── asking before a create ──

/// A run with nobody at the terminal, as CI is, targeting the universe in
/// `[experience]` when `env` is `None` and the `dev` env of the fixture's
/// `rbxplace.toml` otherwise.
async fn sync_unattended(
    shop: &Shop,
    server: &MockServer,
    env: Option<&str>,
    yes: bool,
) -> Result<()> {
    let global = GlobalFlags {
        api_key: Some("test-key".into()),
        cookie: None,
        no_auto_cookie: true,
        auto_cookie: false,
        env: env.map(Into::into),
        place: None,
        places: shop.places_path(),
        universe_id: None,
        place_id: Vec::new(),
    };
    let ctx = ShopCtx {
        config: shop.config_path(),
        global: &global,
        base_url: Some(server.uri()),
    };
    run(
        &ctx,
        Options {
            yes,
            interactive: false,
            ..Options::default()
        },
    )
    .await
}

/// `[experience]` names no env, so no `confirm` can be read for it, and this
/// used to apply without a question. A create cannot be undone, so it asks,
/// and with nobody to answer it refuses before anything is written.
#[tokio::test]
async fn a_create_in_experience_mode_is_refused_unattended_without_yes() {
    let shop = Shop::new(&format!(
        "[experience]\nuniverse_id = {UNIVERSE}\n\n[passes.VIP]\nprice = 499\n"
    ));
    let server = MockServer::start().await;
    mount_creates(&server).await;

    let err = sync_unattended(&shop, &server, None, false)
        .await
        .unwrap_err()
        .to_string();

    assert!(err.contains("--yes"), "names the flag: {err}");
    assert!(err.contains("cannot be undone"), "says why: {err}");
    let reqs = requests(&server).await;
    assert_eq!(
        reqs.iter().filter(|r| is_mutating(r)).count(),
        0,
        "nothing may be written"
    );
    assert!(!shop.lock_path().exists(), "nothing may be recorded");
}

/// The control: the same run with `--yes` creates the pass.
#[tokio::test]
async fn a_create_in_experience_mode_goes_through_with_yes() {
    let shop = Shop::new(&format!(
        "[experience]\nuniverse_id = {UNIVERSE}\n\n[passes.VIP]\nprice = 499\n"
    ));
    let server = MockServer::start().await;
    mount_creates(&server).await;

    sync_unattended(&shop, &server, None, true).await.unwrap();

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "POST", &pass_collection()), 1);
    assert_eq!(shop.lock().env(DEFAULT_ENV).unwrap().passes["VIP"].id, 111);
}

/// An env without `confirm = true` asks too when the plan creates something.
#[tokio::test]
async fn a_create_on_an_env_without_confirm_is_refused_unattended_without_yes() {
    let shop = Shop::new(ONE_OF_EACH);
    let server = MockServer::start().await;
    mount_creates(&server).await;

    let err = sync_unattended(&shop, &server, Some(ENV), false)
        .await
        .unwrap_err()
        .to_string();

    assert!(err.contains("[dev]"), "{err}");
    assert!(err.contains("3 resource(s)"), "{err}");
    assert!(err.contains("--yes"), "{err}");
    let reqs = requests(&server).await;
    assert!(!reqs.iter().any(is_mutating), "nothing may be written");
    assert_eq!(
        count(&reqs, "GET", &badge_quota()),
        0,
        "refused before the quota is read"
    );
}

/// A plan that only updates is asked about as before: not at all, on an env
/// without `confirm = true`.
#[tokio::test]
async fn an_update_alone_is_not_asked_about() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 999
"#,
    );
    shop.write_lock(&vip_locked_at_499());
    let server = MockServer::start().await;
    shop.mount_recorded(&server).await;
    mock(
        &server,
        "PATCH",
        pass_item(4242),
        json!({ "gamePassId": 4242 }),
    )
    .await;

    sync_unattended(&shop, &server, Some(ENV), false)
        .await
        .unwrap();

    let reqs = requests(&server).await;
    assert_eq!(count(&reqs, "PATCH", &pass_item(4242)), 1);
}

/// And as before, an env with `confirm = true` asks about an update, and with
/// nobody to answer the refusal names `--yes` rather than the terminal.
#[tokio::test]
async fn an_update_to_an_env_with_confirm_is_refused_unattended_without_yes() {
    let shop = Shop::new(
        r#"
[passes.VIP]
price = 999
"#,
    );
    std::fs::write(
        shop.places_path(),
        format!("[{ENV}]\nuniverse_id = {UNIVERSE}\nconfirm = true\n"),
    )
    .unwrap();
    shop.write_lock(&vip_locked_at_499());
    let server = MockServer::start().await;
    shop.mount_recorded(&server).await;

    let err = sync_unattended(&shop, &server, Some(ENV), false)
        .await
        .unwrap_err()
        .to_string();

    assert!(err.contains("--yes"), "{err}");
    assert!(
        !err.contains("cannot be undone"),
        "nothing is created: {err}"
    );
    assert!(!requests(&server).await.iter().any(is_mutating));
}
