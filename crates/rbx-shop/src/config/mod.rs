use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use colored::Colorize;
use serde::{Deserialize, Serialize};

pub use crate::toml_write::KeyRename;

/// Every table `rbxshop.toml` gives a meaning to at the top level.
///
mod include;
mod overlay;
mod resolved;
mod resources;

// Re-exported flat, so every `crate::config::PassConfig` outside this module
// keeps working. The split is an arrangement of this file, not a change to the
// shape callers see.
pub use self::{include::*, overlay::*, resolved::*, resources::*};

// Serde defaults, needed by this file's own structs and not part of the shape
// callers see, so imported by name rather than swept up in the glob above.
use self::resources::{default_icon_dir, default_true};
/// A key outside this list is kept: `save_in_place` never deletes what it
/// does not model, and rejecting it would make a config written for a newer
/// rbx unloadable by an older one. But it is not kept *silently*: an ignored
/// key looks exactly like an honoured one from the outside, which is the same
/// argument `rbx env` makes for `rbxplace.toml`.
pub const ROOT_KEYS: &[&str] = &[
    "experience",
    "owner",
    "codegen",
    "icons",
    "gifts",
    "settings",
    "include",
    "passes",
    "badges",
    "products",
    "envs",
];

/// Top-level keys in `content` that this build reads nothing from, sorted.
///
/// Read off the raw document rather than the deserialized struct, so the
/// answer does not depend on which `#[serde]` attributes happen to be on
/// `Config` today.
pub fn unknown_root_keys(content: &str) -> Vec<String> {
    let Ok(root) = content.parse::<toml::Table>() else {
        return Vec::new();
    };
    let mut found: Vec<String> = root
        .keys()
        .filter(|k| !ROOT_KEYS.contains(&k.as_str()))
        .cloned()
        .collect();
    found.sort();
    found
}

/// Whether this is the first time `what` is said about `path`, so a command
/// that loads the main file and then its `[include]` siblings, or loads them
/// twice, says it once per file rather than once per read.
fn first_warning(path: &Path, what: &'static str) -> bool {
    static WARNED: OnceLock<Mutex<HashSet<(PathBuf, &'static str)>>> = OnceLock::new();
    WARNED
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert((path.to_path_buf(), what))
}

/// Name unrecognised top-level keys on stderr. Never fails the command.
fn warn_unknown_root_keys(path: &Path, content: &str) {
    let unknown = unknown_root_keys(content);
    if unknown.is_empty() || !first_warning(path, "root") {
        return;
    }

    eprintln!(
        "{} {}: {} unrecognised top-level key{}, ignored by rbx {}:\n",
        "warning:".yellow().bold(),
        path.display(),
        unknown.len(),
        if unknown.len() == 1 { "" } else { "s" },
        env!("CARGO_PKG_VERSION"),
    );
    for key in &unknown {
        eprintln!("  {}", key.yellow());
    }
    eprintln!(
        "    {} {}",
        "known keys:".dimmed(),
        ROOT_KEYS.join(", ").dimmed()
    );
    eprintln!(
        "\nAn ignored key changes nothing, but it is preserved: `rbx shop pull` and\n\
         `rbx shop rename` write the file back without deleting it. Either it is\n\
         misspelled, or it comes from a release newer than this one."
    );
}

/// Item keys Roblox removed from its API, each with what to write instead.
///
/// Refused rather than warned about like other unknown keys: each one used to
/// do something, so a config that still sets it expects that something, and a
/// sync that went ahead would quietly stop doing it.
pub const REMOVED_ITEM_KEYS: &[(&str, &str)] = &[
    (
        "regional_pricing",
        "use `managed_pricing` instead, which includes regional pricing.",
    ),
    (
        "store_page",
        "remove it. Roblox dropped the setting: a developer product's Shop \
         listing is now set in Creator Hub (Monetization > Shop), which has no \
         API.",
    ),
];

/// Every key from `REMOVED_ITEM_KEYS` that `content` still sets, as
/// `(table, key)`: under `[passes.*]`, `[products.*]` and their
/// `[envs.<name>.*]` overlays.
///
/// Read off the raw document for the same reason as [`unknown_root_keys`],
/// and because the structs no longer have these fields to see them with.
fn removed_item_keys(content: &str) -> Vec<(String, &'static str)> {
    let Ok(root) = content.parse::<toml::Table>() else {
        return Vec::new();
    };
    let mut tables = Vec::new();
    item_tables("", &root, &mut tables);
    if let Some(toml::Value::Table(envs)) = root.get("envs") {
        for (env, overlay) in envs {
            if let toml::Value::Table(overlay) = overlay {
                item_tables(&format!("envs.{env}."), overlay, &mut tables);
            }
        }
    }
    let mut found = Vec::new();
    for (table, item) in tables {
        for (key, _) in REMOVED_ITEM_KEYS {
            if item.contains_key(*key) {
                found.push((table.clone(), *key));
            }
        }
    }
    found
}

fn item_tables<'a>(
    prefix: &str,
    parent: &'a toml::Table,
    out: &mut Vec<(String, &'a toml::Table)>,
) {
    for kind in ["passes", "products"] {
        let Some(toml::Value::Table(items)) = parent.get(kind) else {
            continue;
        };
        for (key, item) in items {
            if let toml::Value::Table(item) = item {
                out.push((format!("{prefix}{kind}.{key}"), item));
            }
        }
    }
}

/// The top-level tables that belong to no resource: settings for the file as a
/// whole. A key inside one is reported by [`unknown_item_keys`] like an item
/// key, because ignoring it is just as silent.
const SETTING_TABLES: &[&str] = &[
    "experience",
    "owner",
    "codegen",
    "icons",
    "gifts",
    "settings",
    "include",
];

/// A key in a `[passes.*]`, `[products.*]` or `[badges.*]` table, in one of
/// their `[envs.<name>.*]` overlays, directly under an `[envs.<name>]` overlay,
/// or in a plain table such as `[settings]`, that this build reads nothing from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownItemKey {
    /// The table as the file spells it: `passes.VIP`, `envs.prod.products.Coins`.
    pub table: String,
    pub key: String,
    /// The other kinds this key is valid on, when it is one of theirs: `trial`
    /// on a product is not a typo, it is a pass key in the wrong place.
    pub valid_on: Vec<ResourceKind>,
}

/// Every key an item table, an env overlay, or one of the plain tables
/// (`SETTING_TABLES`), sets in `content` that the config structs do not read, in file order.
///
/// Read through `serde_ignored`, so what counts as known is whatever the
/// structs deserialize, with no list beside them to fall out of step. Keys
/// from `REMOVED_ITEM_KEYS` are left out: they are refused, and a refusal
/// does not also need a warning. A document that does not parse reports
/// nothing here; the parse error is what the user sees.
///
/// Badge tables never report anything: they refuse an unknown key outright
/// (`deny_unknown_fields`, see `BadgeConfig`), so the parse fails first.
pub fn unknown_item_keys(content: &str) -> Vec<UnknownItemKey> {
    let mut ignored: Vec<Vec<String>> = Vec::new();
    let Ok(deserializer) = toml::Deserializer::parse(content) else {
        return Vec::new();
    };
    let parsed: Result<Config, _> =
        serde_ignored::deserialize(deserializer, |path| ignored.push(segments(&path)));
    if parsed.is_err() {
        return Vec::new();
    }
    // The deserializer visits a table's keys sorted, not in file order, so
    // the paths are put back in the order their keys appear in the file.
    if let Ok(document) = toml::de::DeTable::parse(content) {
        ignored.sort_by_key(|segments| key_offset(document.get_ref(), segments));
    }

    let mut found = Vec::new();
    for segments in ignored {
        // A key in one of the plain tables (`[settings]`, `[codegen]`, ...) is
        // reported under its table, with no kind to hint at: these tables
        // belong to no resource, so a misspelled `default_trail` has nowhere
        // else it could be valid.
        if let [section, _, ..] = segments.as_slice() {
            if SETTING_TABLES.contains(&section.as_str()) {
                let (key, table) = segments.split_last().expect("two segments at least");
                found.push(UnknownItemKey {
                    table: table.join("."),
                    key: key.clone(),
                    valid_on: Vec::new(),
                });
                continue;
            }
        }
        // A key directly under an env overlay that is not one of its three
        // resource sections: `[envs.prod.pass.VIP]` for `passes`, or
        // `[envs.prod] pricee = 5`. serde drops it, so the overlay it was
        // meant to be would silently never apply in that env. Like the plain
        // tables, there is no kind to hint at.
        if let [envs, env, key, ..] = segments.as_slice() {
            if envs == "envs" && !ResourceKind::ALL.into_iter().any(|k| k.section() == key) {
                found.push(UnknownItemKey {
                    table: format!("envs.{env}"),
                    key: key.clone(),
                    valid_on: Vec::new(),
                });
                continue;
            }
        }
        let (table, kind, key) = match segments.as_slice() {
            [kind, item, key] => (format!("{kind}.{item}"), kind, key),
            [envs, env, kind, item, key] if envs == "envs" => {
                (format!("envs.{env}.{kind}.{item}"), kind, key)
            }
            _ => continue,
        };
        let Some(kind) = ResourceKind::ALL.into_iter().find(|k| k.section() == kind) else {
            continue;
        };
        if REMOVED_ITEM_KEYS.iter().any(|(removed, _)| removed == key) {
            continue;
        }
        let valid_on = ResourceKind::ALL
            .into_iter()
            .filter(|other| *other != kind && item_keys(*other).contains(key))
            .collect();
        found.push(UnknownItemKey {
            table,
            key: key.clone(),
            valid_on,
        });
    }
    found
}

/// Where in the file the last key of `segments` is written, for sorting. A path
/// that cannot be followed sorts last.
fn key_offset(table: &toml::de::DeTable<'_>, segments: &[String]) -> usize {
    let Some((first, rest)) = segments.split_first() else {
        return usize::MAX;
    };
    let Some((key, value)) = table.iter().find(|(key, _)| key.get_ref() == first) else {
        return usize::MAX;
    };
    match (rest.is_empty(), value.get_ref()) {
        (true, _) => key.span().start,
        (false, toml::de::DeValue::Table(inner)) => key_offset(inner, rest),
        (false, _) => usize::MAX,
    }
}

/// A `serde_ignored` path as the keys a user typed, without the wrapper
/// layers (`Option`, newtypes) that add a segment nobody could write.
///
/// Walked rather than read off its `Display`, which joins with `.` and would
/// split a quoted item key such as `"vip.pass"` in two.
fn segments(path: &serde_ignored::Path<'_>) -> Vec<String> {
    use serde_ignored::Path;
    match path {
        Path::Root => Vec::new(),
        Path::Seq { parent, index } => {
            let mut out = segments(parent);
            out.push(index.to_string());
            out
        }
        Path::Map { parent, key } => {
            let mut out = segments(parent);
            out.push(key.clone());
            out
        }
        Path::Some { parent }
        | Path::NewtypeStruct { parent }
        | Path::NewtypeVariant { parent } => segments(parent),
    }
}

/// The keys one kind's item table reads, from its overlay struct.
///
/// Every field is set and nothing is defaulted (no `..`), so a field added to
/// an overlay does not compile here until it is a known key; serde supplies
/// the spelling. The overlay rather than the base struct because every field
/// on it is optional and serializes when set, and the two are held to the same
/// key set by a test.
pub fn item_keys(kind: ResourceKind) -> Vec<String> {
    let full = match kind {
        ResourceKind::Pass => toml::Value::try_from(PassOverlay {
            name: Some(String::new()),
            price: Some(0),
            description: Some(String::new()),
            icon: Some(PathBuf::new()),
            for_sale: Some(true),
            managed_pricing: Some(true),
            trial: Some(true),
            create_gift: Some(true),
            path: Some(String::new()),
        }),
        ResourceKind::Badge => toml::Value::try_from(BadgeOverlay {
            name: Some(String::new()),
            description: Some(String::new()),
            icon: Some(PathBuf::new()),
            enabled: Some(true),
            path: Some(String::new()),
        }),
        ResourceKind::Product => toml::Value::try_from(ProductOverlay {
            name: Some(String::new()),
            price: Some(0),
            description: Some(String::new()),
            icon: Some(PathBuf::new()),
            for_sale: Some(true),
            managed_pricing: Some(true),
            create_gift: Some(true),
            path: Some(String::new()),
        }),
    };
    match full {
        Ok(toml::Value::Table(table)) => table.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

/// Name unrecognised item and settings keys on stderr, with the kind they
/// belong to when they belong to another. Never fails the command: like a root key, an item
/// key from a newer release has to leave the file loadable.
fn warn_unknown_item_keys(path: &Path, content: &str) {
    let unknown = unknown_item_keys(content);
    if unknown.is_empty() || !first_warning(path, "items") {
        return;
    }

    eprintln!(
        "{} {}: {} unrecognised key{} in tables, ignored by rbx {}:\n",
        "warning:".yellow().bold(),
        path.display(),
        unknown.len(),
        if unknown.len() == 1 { "" } else { "s" },
        env!("CARGO_PKG_VERSION"),
    );
    for item in &unknown {
        let hint = if item.valid_on.is_empty() {
            String::new()
        } else {
            let kinds: Vec<&str> = item.valid_on.iter().map(|k| k.plural()).collect();
            format!(": `{}` applies to {} only", item.key, kinds.join(" and "))
        };
        eprintln!("  [{}] {}{}", item.table, item.key.yellow(), hint);
    }
    eprintln!(
        "\nAn ignored key changes nothing, but it is preserved: `rbx shop pull` and\n\
         `rbx shop rename` write the file back without deleting it. Either it is\n\
         misspelled, in the wrong table, or from a release newer than this one."
    );
}

/// Fail on any key from [`REMOVED_ITEM_KEYS`], naming each one and what to
/// do instead.
fn refuse_removed_item_keys(path: &Path, content: &str) -> anyhow::Result<()> {
    let found = removed_item_keys(content);
    if found.is_empty() {
        return Ok(());
    }
    let lines: Vec<String> = found
        .iter()
        .map(|(table, key)| {
            let advice = REMOVED_ITEM_KEYS
                .iter()
                .find(|(removed, _)| removed == key)
                .map_or("", |(_, advice)| *advice);
            format!("  [{table}] {key}: {advice}")
        })
        .collect();
    anyhow::bail!(
        "{} sets {} Roblox removed from its API:\n{}",
        path.display(),
        if found.len() == 1 { "a key" } else { "keys" },
        lines.join("\n")
    )
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Config {
    /// Optional standalone fallback universe ID. Only consulted when no
    /// `--env` is passed. With `--env <name>`, the universe id comes from
    /// rbxplace.toml.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub experience: Option<Experience>,

    /// Who owns this project: global to the config, not env-scoped. The one
    /// thing it decides is the payment source for badge creation, and that is
    /// not a free choice: Roblox pays a group-owned game's badge out of group
    /// funds and a user-owned game's out of the user's, with no way to cross
    /// them. So the payer is the owner, necessarily, and this is an override
    /// of `[owner]` in `rbxplace.toml` rather than a second concept.
    ///
    /// Optional. When absent, `ShopCtx::resolve_owner_type` falls back to
    /// `rbxplace.toml`: the env's own `[<env>.owner]` first, then top-level.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<rbx_core::owner::Owner>,

    #[serde(default, skip_serializing_if = "CodegenConfig::is_default")]
    pub codegen: CodegenConfig,

    #[serde(default, skip_serializing_if = "IconsConfig::is_default")]
    pub icons: IconsConfig,

    #[serde(default, skip_serializing_if = "GiftsConfig::is_default")]
    pub gifts: GiftsConfig,

    #[serde(default, skip_serializing_if = "SettingsConfig::is_default")]
    pub settings: SettingsConfig,

    /// Extra files (relative to this one) whose `passes`/`badges`/`products`
    /// tables (and their `[envs.<name>.*]` overlays) get merged in at load
    /// time via `Config::load_merged`. Only meaningful on the main file:
    /// included files must be "pure" resource files (no
    /// `experience`/`owner`/`codegen`/`icons`/`gifts`/`include` of their
    /// own). See <https://rbx-forge.github.io/rbx-deploy/shop-config/> for the `pull`/`rename` limitation this
    /// currently carries.
    #[serde(default, skip_serializing_if = "IncludeConfig::is_empty")]
    pub include: IncludeConfig,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub passes: BTreeMap<String, PassConfig>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub badges: BTreeMap<String, BadgeConfig>,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub products: BTreeMap<String, ProductConfig>,

    /// Per-env overlays. When `--env <name>` is targeted, each overlay map is
    /// merged on top of the base. Resources defined only in `envs.<name>` are
    /// added as env-exclusive.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub envs: BTreeMap<String, EnvOverlay>,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Experience {
    pub universe_id: u64,
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CodegenStyle {
    #[default]
    Flat,
    Nested,
}

impl CodegenStyle {
    fn is_default(&self) -> bool {
        matches!(self, CodegenStyle::Flat)
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct CodegenPaths {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passes: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badges: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub products: Option<String>,
}

impl CodegenPaths {
    pub fn is_default(&self) -> bool {
        self.passes.is_none() && self.badges.is_none() && self.products.is_none()
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct CodegenConfig {
    /// Path to the generated Luau module **folder** (no extension). The folder
    /// will contain `init.luau` (dispatcher + type alias) plus one `<env>.luau`
    /// per env. If left unset, code generation is disabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<PathBuf>,

    /// Also generate a TypeScript definition file (`init.d.ts` next to `init.luau`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub typescript: bool,

    /// Code generation style applied within each env module: "flat" or "nested".
    #[serde(default, skip_serializing_if = "CodegenStyle::is_default")]
    pub style: CodegenStyle,

    #[serde(default, skip_serializing_if = "CodegenPaths::is_default")]
    pub paths: CodegenPaths,

    /// Extra entries injected into every env module: `"path.to.key" = asset_id`.
    /// Shared across all envs (no overlay support for extras).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, u64>,
}

impl CodegenConfig {
    fn is_default(&self) -> bool {
        self.output.is_none()
            && !self.typescript
            && self.style.is_default()
            && self.paths.is_default()
            && self.extra.is_empty()
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct IconsConfig {
    /// Apply alpha bleed to icons before uploading (default: true)
    #[serde(default = "default_true")]
    pub bleed: bool,

    /// Directory for downloaded icons (default: "icons")
    #[serde(default = "default_icon_dir")]
    pub dir: PathBuf,
}

impl Default for IconsConfig {
    fn default() -> Self {
        Self {
            bleed: true,
            dir: default_icon_dir(),
        }
    }
}

impl IconsConfig {
    fn is_default(&self) -> bool {
        self.bleed && self.dir == default_icon_dir()
    }
}

/// The `[settings]` table: defaults every resource inherits unless it
/// overrides them.
///
/// Only the tri-state fields have a default here, because only they have no
/// sensible one baked in. The others already do (`for_sale` is true), and
/// repeating those per project would add a layer without removing any typing.
// No `deny_unknown_fields`: a config written by a newer release has to stay
// loadable, so an unknown key is a warning and never a rejection here. The
// next default added to this table would otherwise make every older binary
// refuse the file outright.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct SettingsConfig {
    /// Managed pricing for every pass and product that states none of its
    /// own. An item's `managed_pricing`, and an env overlay's, both win over
    /// this.
    ///
    /// Unset here means what it means on an item: send no pricing field and
    /// leave Roblox's own setting alone. So this adds a third layer without
    /// adding a third state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_managed_pricing: Option<bool>,
    /// `trial` for every pass that states none of its own, with the same
    /// precedence and the same meaning of unset as `default_managed_pricing`.
    /// Developer products have no trials and ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_trial: Option<bool>,
}

impl SettingsConfig {
    pub fn is_default(&self) -> bool {
        self.default_managed_pricing.is_none() && self.default_trial.is_none()
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct GiftsConfig {
    /// Prefixed to the source's resolved display name for the derived gift
    /// product (e.g. "VIP Pass" -> `"[GIFT] VIP Pass"`). This is the Roblox
    /// display name, independent of `key_prefix` below.
    #[serde(default = "default_gift_label")]
    pub label: String,

    /// Prefixed to the source's TOML key to build the resolved/codegen key,
    /// e.g. with the default "Gift": `VIP` -> `GiftVIP`, `vip_pass` ->
    /// `Giftvip_pass`. Must be non-empty. The source's own TOML key is never
    /// modified by this: see `capitalize_key` for the one exception, which
    /// only affects the copy used in this derived string.
    #[serde(default = "default_gift_key_prefix")]
    pub key_prefix: String,

    /// When true, the source key's first letter is uppercased in the
    /// *derived* gift key only (never in the source's own TOML key): e.g.
    /// with `key_prefix = "gift"`: `vipPass` -> `giftVipPass` instead of the
    /// default `giftvipPass`. Default: `false` (exact concatenation).
    #[serde(default)]
    pub capitalize_key: bool,
}

impl Default for GiftsConfig {
    fn default() -> Self {
        Self {
            label: default_gift_label(),
            key_prefix: default_gift_key_prefix(),
            capitalize_key: false,
        }
    }
}

impl GiftsConfig {
    fn is_default(&self) -> bool {
        self.label == default_gift_label()
            && self.key_prefix == default_gift_key_prefix()
            && !self.capitalize_key
    }
}

fn default_gift_label() -> String {
    "[GIFT] ".to_string()
}

fn default_gift_key_prefix() -> String {
    "Gift".to_string()
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct IncludeConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<PathBuf>,
}

impl IncludeConfig {
    fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}
