#![allow(clippy::unwrap_used)]
use std::collections::BTreeMap;

use rbx_shop::config::{
    item_keys, unknown_item_keys, unknown_root_keys, BadgeConfig, BadgeOverlay, Config, EnvOverlay,
    PassConfig, PassOverlay, ProductConfig, ProductOverlay, ResourceKind, UnknownItemKey,
};
use tempfile::tempdir;

fn write_config(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("rbxshop.toml");
    std::fs::write(&path, content).unwrap();
    (dir, path)
}

#[test]
fn loads_minimal_config_without_experience() {
    let (_dir, path) = write_config(
        r#"
[owner]
type = "user"
id = 123

[passes.VIP]
price = 499
"#,
    );

    let config = Config::load(&path).unwrap();
    assert!(config.experience.is_none());
    assert!(config.owner.is_some());
    assert!(config.passes.contains_key("VIP"));
    assert!(config.envs.is_empty());
}

#[test]
fn loads_standalone_with_experience() {
    let (_dir, path) = write_config(
        r#"
[experience]
universe_id = 42

[owner]
type = "group"
id = 7

[passes.VIP]
price = 999
"#,
    );

    let config = Config::load(&path).unwrap();
    let exp = config.experience.as_ref().unwrap();
    assert_eq!(exp.universe_id, 42);
    let owner = config.owner.as_ref().unwrap();
    assert_eq!(owner.id, 7);
}

#[test]
fn settings_default_fills_only_the_resources_that_state_nothing() {
    let (_dir, path) = write_config(
        r#"
[settings]
default_managed_pricing = true

[passes.Inherits]
price = 499

[passes.OptsOut]
price = 499
managed_pricing = false

[products.AlsoInherits]
price = 99
"#,
    );

    let resolved = Config::load_merged(&path)
        .unwrap()
        .resolve_env(None)
        .unwrap();

    assert_eq!(
        resolved.passes["Inherits"].managed_pricing,
        Some(true),
        "a pass stating nothing takes the project default"
    );
    assert_eq!(
        resolved.passes["OptsOut"].managed_pricing,
        Some(false),
        "an explicit false asked for off, and the default must not flip it back"
    );
    assert_eq!(
        resolved.products["AlsoInherits"].managed_pricing,
        Some(true)
    );
}

/// Without the table, nothing is filled in: the field stays unset, which is
/// what keeps a sync from sending a pricing field nobody asked for.
#[test]
fn no_settings_table_leaves_managed_pricing_unset() {
    let (_dir, path) = write_config(
        r#"
[passes.VIP]
price = 499
"#,
    );

    let resolved = Config::load_merged(&path)
        .unwrap()
        .resolve_env(None)
        .unwrap();

    assert_eq!(resolved.passes["VIP"].managed_pricing, None);
}

/// The env overlay sits between the item and the default, and beats both.
#[test]
fn an_env_overlay_beats_the_settings_default() {
    let (_dir, path) = write_config(
        r#"
[settings]
default_managed_pricing = true

[passes.VIP]
price = 499

[envs.staging.passes.VIP]
managed_pricing = false
"#,
    );

    let config = Config::load_merged(&path).unwrap();

    assert_eq!(
        config.resolve_env(Some("staging")).unwrap().passes["VIP"].managed_pricing,
        Some(false)
    );
    assert_eq!(
        config.resolve_env(Some("prod")).unwrap().passes["VIP"].managed_pricing,
        Some(true),
        "an env with no overlay still gets the default"
    );
}

/// A derived gift product is resolved like any other resource, so it inherits
/// the default too rather than being the one thing the table misses.
#[test]
fn a_derived_gift_inherits_the_settings_default() {
    let (_dir, path) = write_config(
        r#"
[settings]
default_managed_pricing = true

[passes.VIP]
price = 499
create_gift = true
"#,
    );

    let resolved = Config::load_merged(&path)
        .unwrap()
        .resolve_env(None)
        .unwrap();

    assert_eq!(resolved.products["GiftVIP"].managed_pricing, Some(true));
}

/// `default_trial` fills passes the way `default_managed_pricing` does, with
/// the item and the env overlay winning over it.
#[test]
fn the_trial_default_fills_only_the_passes_that_state_nothing() {
    let (_dir, path) = write_config(
        r#"
[settings]
default_trial = true

[passes.Inherits]
price = 499

[passes.OptsOut]
price = 499
trial = false

[envs.staging.passes.Inherits]
trial = false
"#,
    );

    let config = Config::load_merged(&path).unwrap();
    let base = config.resolve_env(None).unwrap();
    assert_eq!(base.passes["Inherits"].trial, Some(true));
    assert_eq!(base.passes["OptsOut"].trial, Some(false));
    assert_eq!(
        config.resolve_env(Some("staging")).unwrap().passes["Inherits"].trial,
        Some(false)
    );
}

/// A trial asked for on a pass that is off sale is named, once per pass and
/// per env as resolved, and a pass on sale or silent is not.
#[test]
fn a_trial_on_a_pass_off_sale_is_warned_about() {
    let (_dir, path) = write_config(
        r#"
[passes.OffSale]
price = 499
for_sale = false
trial = true

[passes.OnSale]
price = 499
trial = true

[passes.Silent]
price = 499
for_sale = false

[envs.prod.passes.OffSale]
for_sale = true
"#,
    );

    let config = Config::load_merged(&path).unwrap();
    let warnings = config.resolve_env(None).unwrap().trial_warnings();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("'OffSale'"), "{warnings:?}");
    assert!(warnings[0].contains("off sale"), "{warnings:?}");
    assert!(
        config
            .resolve_env(Some("prod"))
            .unwrap()
            .trial_warnings()
            .is_empty(),
        "the env puts it on sale, so there is nothing to warn about"
    );
}

#[test]
fn resolve_env_returns_base_when_no_overlay() {
    let config = Config {
        experience: None,
        owner: None,
        codegen: Default::default(),
        icons: Default::default(),
        gifts: Default::default(),
        settings: Default::default(),
        include: Default::default(),
        passes: BTreeMap::from([(
            "VIP".to_string(),
            PassConfig {
                name: None,
                price: Some(499),
                description: None,
                icon: None,
                for_sale: true,
                managed_pricing: None,
                trial: None,
                create_gift: false,
                path: None,
            },
        )]),
        badges: BTreeMap::new(),
        products: BTreeMap::new(),
        envs: BTreeMap::new(),
    };
    let resolved = config.resolve_env(Some("dev")).unwrap();
    assert_eq!(resolved.passes.get("VIP").unwrap().price, Some(499));
}

#[test]
fn resolve_env_applies_overlay_on_existing_pass() {
    let mut envs = BTreeMap::new();
    envs.insert(
        "prod".to_string(),
        EnvOverlay {
            passes: BTreeMap::from([(
                "VIP".to_string(),
                PassOverlay {
                    price: Some(999),
                    ..Default::default()
                },
            )]),
            badges: BTreeMap::new(),
            products: BTreeMap::new(),
        },
    );

    let config = Config {
        experience: None,
        owner: None,
        codegen: Default::default(),
        icons: Default::default(),
        gifts: Default::default(),
        settings: Default::default(),
        include: Default::default(),
        passes: BTreeMap::from([(
            "VIP".to_string(),
            PassConfig {
                name: None,
                price: Some(499),
                description: None,
                icon: None,
                for_sale: true,
                managed_pricing: None,
                trial: None,
                create_gift: false,
                path: None,
            },
        )]),
        badges: BTreeMap::new(),
        products: BTreeMap::new(),
        envs,
    };

    let dev = config.resolve_env(Some("dev")).unwrap();
    assert_eq!(dev.passes.get("VIP").unwrap().price, Some(499));

    let prod = config.resolve_env(Some("prod")).unwrap();
    assert_eq!(prod.passes.get("VIP").unwrap().price, Some(999));
}

#[test]
fn resolve_env_adds_env_exclusive_pass() {
    let mut envs = BTreeMap::new();
    envs.insert(
        "dev".to_string(),
        EnvOverlay {
            passes: BTreeMap::from([(
                "BetaPass".to_string(),
                PassOverlay {
                    price: Some(0),
                    description: Some("Beta only".to_string()),
                    ..Default::default()
                },
            )]),
            badges: BTreeMap::new(),
            products: BTreeMap::new(),
        },
    );
    let config = Config {
        experience: None,
        owner: None,
        codegen: Default::default(),
        icons: Default::default(),
        gifts: Default::default(),
        settings: Default::default(),
        include: Default::default(),
        passes: BTreeMap::new(),
        badges: BTreeMap::new(),
        products: BTreeMap::new(),
        envs,
    };

    let prod = config.resolve_env(Some("prod")).unwrap();
    assert!(prod.passes.is_empty());

    let dev = config.resolve_env(Some("dev")).unwrap();
    assert_eq!(dev.passes.get("BetaPass").unwrap().price, Some(0));
}

#[test]
fn resolve_env_errors_on_overlay_only_product_without_price() {
    let mut envs = BTreeMap::new();
    envs.insert(
        "dev".to_string(),
        EnvOverlay {
            passes: BTreeMap::new(),
            badges: BTreeMap::new(),
            products: BTreeMap::from([(
                "Skin".to_string(),
                ProductOverlay {
                    description: Some("forgot price".into()),
                    ..Default::default()
                },
            )]),
        },
    );
    let config = Config {
        experience: None,
        owner: None,
        codegen: Default::default(),
        icons: Default::default(),
        gifts: Default::default(),
        settings: Default::default(),
        include: Default::default(),
        passes: BTreeMap::new(),
        badges: BTreeMap::new(),
        products: BTreeMap::new(),
        envs,
    };
    let err = config.resolve_env(Some("dev")).unwrap_err();
    assert!(err.to_string().contains("price"));
}

#[test]
fn badge_overlay_enabled_override() {
    let mut envs = BTreeMap::new();
    envs.insert(
        "dev".to_string(),
        EnvOverlay {
            passes: BTreeMap::new(),
            badges: BTreeMap::from([(
                "Welcome".to_string(),
                BadgeOverlay {
                    enabled: Some(false),
                    ..Default::default()
                },
            )]),
            products: BTreeMap::new(),
        },
    );
    let config = Config {
        experience: None,
        owner: None,
        codegen: Default::default(),
        icons: Default::default(),
        gifts: Default::default(),
        settings: Default::default(),
        include: Default::default(),
        passes: BTreeMap::new(),
        badges: BTreeMap::from([(
            "Welcome".to_string(),
            BadgeConfig {
                name: None,
                description: Some("Hi".into()),
                icon: None,
                enabled: true,
                path: None,
            },
        )]),
        products: BTreeMap::new(),
        envs,
    };

    let prod = config.resolve_env(Some("prod")).unwrap();
    assert!(prod.badges.get("Welcome").unwrap().enabled);

    let dev = config.resolve_env(Some("dev")).unwrap();
    assert!(!dev.badges.get("Welcome").unwrap().enabled);
}

#[test]
fn default_template_parses() {
    let (_dir, path) = write_config(&Config::default_template());
    let _ = Config::load(&path).unwrap();
}

#[test]
fn create_gift_derives_a_product_at_resolve_time() {
    let (_dir, path) = write_config(
        r#"
[passes.VIP]
name = "VIP Pass"
price = 499
description = "VIP access"
create_gift = true
"#,
    );
    let config = Config::load(&path).unwrap();
    let resolved = config.resolve_env(None).unwrap();

    assert!(resolved.passes["VIP"].create_gift);
    let gift = resolved
        .products
        .get("GiftVIP")
        .expect("gift product derived");
    assert_eq!(gift.name.as_deref(), Some("[GIFT] VIP Pass"));
    assert_eq!(gift.price, 499);
    assert_eq!(gift.description.as_deref(), Some("VIP access"));
}

#[test]
fn custom_gifts_label_is_used_as_prefix() {
    let (_dir, path) = write_config(
        r#"
[gifts]
label = "GIFT - "

[products.Coins100]
price = 99
create_gift = true
"#,
    );
    let config = Config::load(&path).unwrap();
    let resolved = config.resolve_env(None).unwrap();
    let gift = resolved.products.get("GiftCoins100").unwrap();
    assert_eq!(gift.name.as_deref(), Some("GIFT - Coins100"));
}

#[test]
fn create_gift_can_be_env_exclusive_via_overlay() {
    let (_dir, path) = write_config(
        r#"
[passes.VIP]
price = 499

[envs.dev.passes.VIP]
create_gift = true
"#,
    );
    let config = Config::load(&path).unwrap();

    let prod = config.resolve_env(Some("prod")).unwrap();
    assert!(!prod.products.contains_key("GiftVIP"));

    let dev = config.resolve_env(Some("dev")).unwrap();
    assert!(dev.products.contains_key("GiftVIP"));
}

#[test]
fn create_gift_can_be_disabled_per_env_override() {
    let (_dir, path) = write_config(
        r#"
[passes.VIP]
price = 499
create_gift = true

[envs.dev.passes.VIP]
create_gift = false
"#,
    );
    let config = Config::load(&path).unwrap();

    let prod = config.resolve_env(Some("prod")).unwrap();
    assert!(prod.products.contains_key("GiftVIP"));

    let dev = config.resolve_env(Some("dev")).unwrap();
    assert!(!dev.products.contains_key("GiftVIP"));
}

#[test]
fn create_gift_collision_with_real_product_errors() {
    let (_dir, path) = write_config(
        r#"
[passes.VIP]
price = 499
create_gift = true

[products.GiftVIP]
price = 1
"#,
    );
    let config = Config::load(&path).unwrap();
    let err = config.resolve_env(None).unwrap_err();
    assert!(err.to_string().contains("GiftVIP"));
}

/// The silent path this exists for: a pass key on a product parsed, did
/// nothing, and said nothing.
#[test]
fn a_pass_key_on_a_product_is_named_with_the_kind_it_belongs_to() {
    let found = unknown_item_keys(
        r#"
[products.Coins]
price = 99
trial = true
"#,
    );
    assert_eq!(
        found,
        [UnknownItemKey {
            table: "products.Coins".into(),
            key: "trial".into(),
            valid_on: vec![ResourceKind::Pass],
        }]
    );
}

#[test]
fn a_misspelled_key_is_named_in_its_table_and_in_an_env_overlay() {
    let found = unknown_item_keys(
        r#"
[passes.VIP]
price = 499
for_sael = false

[envs.prod.products.Coins]
enabled = false
"#,
    );
    let named: Vec<(&str, &str, &[ResourceKind])> = found
        .iter()
        .map(|u| (u.table.as_str(), u.key.as_str(), u.valid_on.as_slice()))
        .collect();
    assert_eq!(
        named,
        [
            ("passes.VIP", "for_sael", &[][..]),
            (
                "envs.prod.products.Coins",
                "enabled",
                &[ResourceKind::Badge][..]
            ),
        ]
    );
}

/// A quoted item key with a dot in it is one table, not two segments.
#[test]
fn a_dotted_item_key_stays_one_table() {
    let found = unknown_item_keys("[passes.\"vip.pass\"]\nnope = 1\n");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].table, "passes.vip.pass");
    assert_eq!(found[0].key, "nope");
}

/// Every key the structs read, and the root tables, are not reported; a key
/// Roblox removed is refused instead, and a refusal does not also warn.
#[test]
fn known_and_removed_keys_are_not_reported() {
    let every_key = r#"
[experience]
universe_id = 1234567890

[owner]
type = "user"
id = 1234567890

[codegen]
output = "src/shared/Shop"
typescript = true
style = "nested"

[codegen.paths]
passes = "Passes"
badges = "Badges"
products = "Products"

[codegen.extra]
"a.b" = 1

[icons]
bleed = true

[gifts]
label = "[GIFT] "
key_prefix = "Gift"
capitalize_key = false

[include]
files = ["more.toml"]

[settings]
default_managed_pricing = true
default_trial = true

[passes.VIP]
name = "VIP"
price = 499
description = "d"
icon = "vip.png"
for_sale = true
managed_pricing = true
trial = true
create_gift = true
path = "shop"

[products.Coins]
name = "Coins"
price = 99
description = "d"
icon = "coins.png"
for_sale = true
managed_pricing = true
create_gift = true
path = "shop"

[badges.Welcome]
name = "Welcome"
description = "d"
icon = "w.png"
enabled = true
path = "rewards"

[envs.prod.passes.VIP]
trial = false
"#;
    assert!(unknown_item_keys(every_key).is_empty());
    assert!(
        unknown_root_keys(every_key).is_empty(),
        "`settings` is a root table: {:?}",
        unknown_root_keys(every_key)
    );
    assert!(unknown_item_keys("[passes.VIP]\nregional_pricing = true\n").is_empty());
}

/// The silent path this closes: a misspelled `default_trail` parsed, set
/// nothing, and said nothing, so every pass kept the Roblox default the user
/// meant to change.
#[test]
fn a_misspelled_settings_key_is_named_in_its_table() {
    let found = unknown_item_keys(
        "[settings]
default_trail = true
default_trial = false
",
    );
    assert_eq!(
        found,
        [UnknownItemKey {
            table: "settings".into(),
            key: "default_trail".into(),
            valid_on: Vec::new(),
        }]
    );
}

#[test]
fn every_plain_table_reports_an_ignored_key_and_nested_ones_name_their_table() {
    let found = unknown_item_keys(
        r#"
[experience]
universe_id = 1234567890
universe = 1

[owner]
type = "user"
id = 1234567890
group = 5

[codegen]
output = "src/shared/Shop"
outptu = "x"

[codegen.paths]
passes = "Passes"
pass = "x"

[icons]
bleed = true
blead = true

[gifts]
label = "[GIFT] "
lable = "x"

[include]
files = []
file = []

[settings]
default_trail = true
"#,
    );
    let named: Vec<(&str, &str)> = found
        .iter()
        .map(|u| (u.table.as_str(), u.key.as_str()))
        .collect();
    assert_eq!(
        named,
        [
            ("experience", "universe"),
            ("owner", "group"),
            ("codegen", "outptu"),
            ("codegen.paths", "pass"),
            ("icons", "blead"),
            ("gifts", "lable"),
            ("include", "file"),
            ("settings", "default_trail"),
        ]
    );
    assert!(found.iter().all(|u| u.valid_on.is_empty()));
}

/// The warning is printed on load and never fails it, like the item keys.
#[test]
fn a_misspelled_settings_key_still_loads() {
    let (_dir, path) = write_config(
        "[settings]
default_trail = true
",
    );
    let config = Config::load(&path).expect("an unknown key is a warning, not an error");
    assert!(config.settings.default_trial.is_none());
}

/// The silent path this closes: `[envs.prod.pass.VIP]` (for `passes`) parsed,
/// set nothing, and said nothing, so the overlay never applied in prod.
#[test]
fn a_misspelled_overlay_section_is_named_under_its_env() {
    let found = unknown_item_keys(
        r#"
[passes.VIP]
price = 499

[envs.prod.pass.VIP]
price = 99

[envs.prod.passes.VIP]
price = 199
"#,
    );
    assert_eq!(
        found,
        [UnknownItemKey {
            table: "envs.prod".into(),
            key: "pass".into(),
            valid_on: Vec::new(),
        }]
    );
}

#[test]
fn a_stray_key_directly_in_an_env_overlay_is_named() {
    let found = unknown_item_keys(
        r#"
[envs.prod]
pricee = 5

[envs.prod.products.Coins]
price = 10

[envs.dev]
for_sale = false
"#,
    );
    let named: Vec<(&str, &str)> = found
        .iter()
        .map(|u| (u.table.as_str(), u.key.as_str()))
        .collect();
    assert_eq!(named, [("envs.prod", "pricee"), ("envs.dev", "for_sale")]);
    assert!(found.iter().all(|u| u.valid_on.is_empty()));
}

#[test]
fn the_three_overlay_sections_are_not_reported() {
    assert!(unknown_item_keys(
        r#"
[envs.prod.passes.VIP]
price = 1

[envs.prod.badges.Welcome]
enabled = false

[envs.prod.products.Coins]
price = 2
"#
    )
    .is_empty());
}

/// A misspelled top-level `[env.prod]` is not an overlay at all, so it is the
/// root-key warning that names it, not the item-key one.
#[test]
fn a_misspelled_top_level_env_table_is_named_as_a_root_key() {
    let content = "[env.prod.passes.VIP]
price = 99
";
    assert_eq!(unknown_root_keys(content), ["env"]);
    assert!(unknown_item_keys(content).is_empty());
}

/// The warning is printed on load and never fails it.
#[test]
fn a_misspelled_overlay_section_still_loads() {
    let (_dir, path) = write_config(
        "[passes.VIP]
price = 499

[envs.prod.pass.VIP]
price = 99
",
    );
    let config = Config::load(&path).expect("an unknown key is a warning, not an error");
    assert_eq!(config.passes["VIP"].price, Some(499));
}

/// Warned about, never refused: a key from a newer release, in the main file
/// or an included one, leaves the config loadable.
#[test]
fn an_unknown_item_key_still_loads_in_an_included_file() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("rbxshop.toml");
    std::fs::write(
        &main_path,
        "[include]\nfiles = [\"rbxshop.extra.toml\"]\n\n[passes.VIP]\nprice = 1\nfrom_the_future = 1\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("rbxshop.extra.toml"),
        "[products.Coins]\nprice = 99\ntrial = true\n",
    )
    .unwrap();

    let config = Config::load_merged(&main_path).unwrap();
    assert!(config.products.contains_key("Coins"));
    assert!(config.passes.contains_key("VIP"));
}

/// `item_keys` reads the overlays. The base structs have to agree with them,
/// or a key valid on `[passes.*]` would be reported as unknown on
/// `[envs.<name>.passes.*]`, or the other way round. Built with every field
/// and no `..`, like `item_keys`, so a field added to one side only fails to
/// compile here or fails this assertion.
#[test]
fn the_item_keys_match_the_base_structs() {
    fn keys<T: serde::Serialize>(value: T) -> Vec<String> {
        match toml::Value::try_from(value).unwrap() {
            toml::Value::Table(table) => table.keys().cloned().collect(),
            other => panic!("not a table: {other}"),
        }
    }
    let pass = PassConfig {
        name: Some(String::new()),
        price: Some(0),
        description: Some(String::new()),
        icon: Some("i.png".into()),
        for_sale: true,
        managed_pricing: Some(true),
        trial: Some(true),
        create_gift: true,
        path: Some(String::new()),
    };
    let badge = BadgeConfig {
        name: Some(String::new()),
        description: Some(String::new()),
        icon: Some("i.png".into()),
        enabled: true,
        path: Some(String::new()),
    };
    let product = ProductConfig {
        name: Some(String::new()),
        price: 0,
        description: Some(String::new()),
        icon: Some("i.png".into()),
        for_sale: true,
        managed_pricing: Some(true),
        create_gift: true,
        path: Some(String::new()),
    };
    assert_eq!(keys(pass), item_keys(ResourceKind::Pass));
    assert_eq!(keys(badge), item_keys(ResourceKind::Badge));
    assert_eq!(keys(product), item_keys(ResourceKind::Product));
}

#[test]
fn create_gift_on_a_badge_is_rejected_rather_than_silently_ignored() {
    let (_dir, path) = write_config(
        r#"
[badges.Welcome]
description = "hi"
create_gift = true
"#,
    );
    let err = Config::load(&path).unwrap_err();
    assert!(format!("{err:?}").contains("unknown field"));
}

#[test]
fn load_merged_pulls_in_resources_from_included_files() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("rbxshop.toml");
    std::fs::write(
        &main_path,
        r#"
[include]
files = ["rbxshop.badges.toml"]

[passes.VIP]
price = 499
"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("rbxshop.badges.toml"),
        r#"
[badges.Welcome]
description = "hi"
"#,
    )
    .unwrap();

    let config = Config::load_merged(&main_path).unwrap();
    assert!(config.passes.contains_key("VIP"));
    assert!(config.badges.contains_key("Welcome"));
}

#[test]
fn load_merged_is_a_no_op_without_include() {
    let (_dir, path) = write_config(
        r#"
[passes.VIP]
price = 499
"#,
    );
    let plain = Config::load(&path).unwrap();
    let merged = Config::load_merged(&path).unwrap();
    assert_eq!(plain.passes.len(), merged.passes.len());
}

#[test]
fn load_merged_errors_on_duplicate_key_across_files() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("rbxshop.toml");
    std::fs::write(
        &main_path,
        r#"
[include]
files = ["rbxshop.extra.toml"]

[passes.VIP]
price = 499
"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("rbxshop.extra.toml"),
        r#"
[passes.VIP]
price = 999
"#,
    )
    .unwrap();

    let err = Config::load_merged(&main_path).unwrap_err();
    assert!(err.to_string().contains("VIP"));
}

#[test]
fn load_merged_rejects_non_resource_sections_in_included_file() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("rbxshop.toml");
    std::fs::write(
        &main_path,
        r#"
[include]
files = ["rbxshop.extra.toml"]
"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("rbxshop.extra.toml"),
        r#"
[owner]
type = "user"
id = 1
"#,
    )
    .unwrap();

    let err = Config::load_merged(&main_path).unwrap_err();
    assert!(err.to_string().contains("may only contain"));
}

/// `[settings]` is global like the other non-resource tables, so an included
/// file may not carry one. Left to merge silently, a project default declared
/// in the wrong file would be read, dropped, and never applied.
#[test]
fn load_merged_rejects_a_settings_table_in_an_included_file() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("rbxshop.toml");
    std::fs::write(
        &main_path,
        r#"
[include]
files = ["rbxshop.extra.toml"]
"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("rbxshop.extra.toml"),
        r#"
[settings]
default_managed_pricing = true

[passes.VIP]
price = 499
"#,
    )
    .unwrap();

    let err = Config::load_merged(&main_path).unwrap_err().to_string();
    assert!(err.contains("may only contain"), "{err}");
    assert!(err.contains("settings"), "the message must name it: {err}");
}

#[test]
fn gift_key_prefix_is_configurable_and_the_source_key_is_never_transformed() {
    let (_dir, path) = write_config(
        r#"
[gifts]
key_prefix = "gift"

[passes.vip_pass]
price = 499
create_gift = true
"#,
    );
    let config = Config::load(&path).unwrap();
    let resolved = config.resolve_env(None).unwrap();
    // Lowercase prefix, source key untouched (no case conversion).
    assert!(resolved.products.contains_key("giftvip_pass"));
}

#[test]
fn empty_gift_key_prefix_is_rejected() {
    let (_dir, path) = write_config(
        r#"
[gifts]
key_prefix = ""

[passes.VIP]
price = 499
create_gift = true
"#,
    );
    let config = Config::load(&path).unwrap();
    let err = config.resolve_env(None).unwrap_err();
    assert!(err.to_string().contains("key_prefix"));
}

#[test]
fn load_merged_pulls_in_env_overlays_from_included_files() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("rbxshop.toml");
    std::fs::write(
        &main_path,
        r#"
[include]
files = ["rbxshop.passes.toml"]
"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("rbxshop.passes.toml"),
        r#"
[passes.VIP]
price = 499

[envs.prod.passes.VIP]
price = 999
"#,
    )
    .unwrap();

    let config = Config::load_merged(&main_path).unwrap();
    let prod = config.resolve_env(Some("prod")).unwrap();
    assert_eq!(prod.passes["VIP"].price, Some(999));
    let dev = config.resolve_env(Some("dev")).unwrap();
    assert_eq!(dev.passes["VIP"].price, Some(499));
}

#[test]
fn load_merged_errors_on_duplicate_overlay_across_files() {
    let dir = tempdir().unwrap();
    let main_path = dir.path().join("rbxshop.toml");
    std::fs::write(
        &main_path,
        r#"
[include]
files = ["rbxshop.extra.toml"]

[envs.prod.passes.VIP]
price = 999
"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("rbxshop.extra.toml"),
        r#"
[envs.prod.passes.VIP]
price = 111
"#,
    )
    .unwrap();

    let err = Config::load_merged(&main_path).unwrap_err();
    assert!(err.to_string().contains("prod"));
    assert!(err.to_string().contains("VIP"));
}

#[test]
fn gift_capitalize_key_produces_a_readable_compound_identifier() {
    let (_dir, path) = write_config(
        r#"
[gifts]
key_prefix = "gift"
capitalize_key = true

[passes.vipPass]
price = 499
create_gift = true
"#,
    );
    let config = Config::load(&path).unwrap();
    let resolved = config.resolve_env(None).unwrap();
    assert!(resolved.products.contains_key("giftVipPass"));
    assert!(!resolved.products.contains_key("giftvipPass"));
}

// ── Keys Roblox removed from its API ──
//
// Refused, never ignored: a config that still sets one expects it to do
// something, and a sync that went ahead would quietly stop doing it.

#[test]
fn regional_pricing_is_refused_with_its_replacement() {
    let (_dir, path) = write_config(
        r#"
[passes.VIP]
price = 499
regional_pricing = true
"#,
    );
    let err = format!("{:#}", Config::load(&path).unwrap_err());
    assert!(err.contains("[passes.VIP] regional_pricing"), "{err}");
    assert!(err.contains("managed_pricing"), "{err}");
}

#[test]
fn store_page_is_refused_and_points_at_creator_hub() {
    let (_dir, path) = write_config(
        r#"
[products.Coins]
price = 99
store_page = false
"#,
    );
    let err = format!("{:#}", Config::load(&path).unwrap_err());
    assert!(err.contains("[products.Coins] store_page"), "{err}");
    assert!(err.contains("Creator Hub"), "{err}");
}

/// An overlay and an included file are read the same way, so neither carries
/// the key past the check the main tables get.
#[test]
fn a_removed_key_is_refused_in_an_overlay_and_in_an_included_file() {
    let (_dir, path) = write_config(
        r#"
[envs.prod.products.Coins]
price = 99
store_page = true

[envs.prod.passes.VIP]
regional_pricing = false
"#,
    );
    let err = format!("{:#}", Config::load(&path).unwrap_err());
    assert!(
        err.contains("[envs.prod.products.Coins] store_page"),
        "{err}"
    );
    assert!(
        err.contains("[envs.prod.passes.VIP] regional_pricing"),
        "{err}"
    );

    let dir = tempdir().unwrap();
    let main_path = dir.path().join("rbxshop.toml");
    std::fs::write(&main_path, "[include]\nfiles = [\"products.toml\"]\n").unwrap();
    std::fs::write(
        dir.path().join("products.toml"),
        "[products.Coins]\nprice = 99\nregional_pricing = true\n",
    )
    .unwrap();
    let err = format!("{:#}", Config::load_merged(&main_path).unwrap_err());
    assert!(err.contains("[products.Coins] regional_pricing"), "{err}");
}

/// The same names outside an item's own table are not the removed keys.
#[test]
fn a_removed_key_name_outside_an_item_table_is_not_refused() {
    let (_dir, path) = write_config(
        r#"
[codegen.extra]
"products.store_page" = 1

[passes.VIP]
price = 499
description = "regional_pricing = true"
"#,
    );
    Config::load(&path).unwrap();
}
