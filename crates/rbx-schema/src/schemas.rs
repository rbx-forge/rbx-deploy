//! The registry: one entry per config file the CLI reads.
//!
//! Adding a config file means adding a line to [`all`] and a `JsonSchema`
//! derive on its root model. Nothing else here is per-file.

use schemars::generate::{SchemaGenerator, SchemaSettings};
use schemars::JsonSchema;
use serde_json::Value;

/// One generated schema, and the config file it describes.
#[derive(Debug)]
pub struct Schema {
    /// The TOML file this validates, e.g. `rbxplace.toml`. Used in the
    /// schema's own `title`/`description` and in error messages.
    pub config_file: &'static str,
    /// Output file name under `schemas/`.
    pub file_name: &'static str,
    pub body: schemars::Schema,
}

/// Draft 7, not the 2020-12 default.
///
/// taplo and VS Code's Even Better TOML (the two consumers this exists for)
/// are built on draft 7 validators. Emitting 2020-12 makes them fall back to a
/// best-effort reading of a document they do not fully understand, which is a
/// silent partial validation rather than an error, and the worst of both.
fn settings() -> SchemaSettings {
    SchemaSettings::draft07()
}

fn build<T: JsonSchema>(
    config_file: &'static str,
    file_name: &'static str,
    description: &'static str,
) -> Schema {
    finish::<T>(config_file, file_name, description, None)
}

/// Like [`build`], but for a file whose top level is `#[serde(flatten)]`ed map
/// of `V`: every table the named fields do not claim is a `V`.
///
/// This needs saying explicitly because **schemars emits nothing at all for a
/// flattened map**. `rbxplace.toml` and `rbxconfig.toml` are almost entirely
/// that shape, so without this their schemas validated the two or three named
/// keys and silently accepted anything else: no completion inside `[dev]`, no
/// error on `universe_id = "123"`, which is the validation people install this
/// for. The generated schema looked plausible, which is the bad kind of wrong.
///
/// One line per file, next to the file name, and
/// `the_env_tables_are_validated` fails if either loses it.
fn build_map<T: JsonSchema, V: JsonSchema>(
    config_file: &'static str,
    file_name: &'static str,
    description: &'static str,
) -> Schema {
    let mut generator = settings().into_generator();
    // Registers `V` (and everything it references) in the definitions that
    // `into_root_schema_for` then collects.
    let value = generator.subschema_for::<V>();
    finish::<T>(
        config_file,
        file_name,
        description,
        Some((generator, value)),
    )
}

fn finish<T: JsonSchema>(
    config_file: &'static str,
    file_name: &'static str,
    description: &'static str,
    map: Option<(SchemaGenerator, schemars::Schema)>,
) -> Schema {
    let (generator, additional) = match map {
        Some((generator, value)) => (generator, Some(value)),
        None => (settings().into_generator(), None),
    };
    let mut body = generator.into_root_schema_for::<T>();

    if let Some(value) = additional {
        body.insert("additionalProperties".to_string(), value.to_value());
    }

    // The root model's Rust name (`PlacesFile`, `RawFile`) is an implementation
    // detail and reads as noise in an editor's hover. The file name is what the
    // user is looking at.
    body.insert("title".to_string(), config_file.into());
    body.insert("description".to_string(), description.into());

    if config_file == "rbxshop.toml" {
        reject_removed_item_keys(&mut body);
    }
    tidy(&mut body);

    Schema {
        config_file,
        file_name,
        body,
    }
}

/// Make the schema of `rbxshop.toml` reject the keys `rbx shop` refuses.
///
/// `rbx shop` refuses `store_page` and `regional_pricing` on a pass or product
/// (and on their per-env overlays) because Roblox removed them, and a config
/// that still sets one stops with a message saying what to write instead. The
/// structs no longer have those fields, so the derive says nothing about them
/// and the schema accepted a key the tool rejects. The rule is that the schema
/// is never stricter than the tool; this is the same mismatch in the other
/// direction, where the editor says a file is fine and the command says it is
/// not.
///
/// A property whose schema is `not: {}` rejects every value. Unlike closing
/// `additionalProperties` (which the rule forbids, since it would also reject
/// keys from a newer release) it names only the removed keys. The description
/// carries the advice from the tool's own list, read from it so the two cannot
/// drift, and still shows as the hover text. `x-taplo.hidden` keeps taplo from
/// offering the removed keys as completions, now that they are listed.
fn reject_removed_item_keys(body: &mut schemars::Schema) {
    let Some(Value::Object(definitions)) = body.get_mut("definitions") else {
        return;
    };
    for name in [
        "PassConfig",
        "PassOverlay",
        "ProductConfig",
        "ProductOverlay",
    ] {
        let Some(Value::Object(properties)) = definitions
            .get_mut(name)
            .and_then(|definition| definition.get_mut("properties"))
        else {
            continue;
        };
        for (key, advice) in rbx_shop::config::REMOVED_ITEM_KEYS {
            properties.insert(
                (*key).to_string(),
                serde_json::json!({
                    "description": format!("Removed by Roblox, and refused by `rbx shop`: {advice}"),
                    "not": {},
                    "x-taplo": { "hidden": true },
                }),
            );
        }
    }
}

/// Join the lines of each paragraph of a doc comment, keeping the lines that
/// are structure rather than prose.
///
/// A line-by-line pass that knows whether it is inside a fence, not a split on
/// blank lines: a fenced block can hold a blank line of its own, and a
/// paragraph can introduce a fence without a blank line before it, and both
/// used to have their lines joined into one. Fenced lines (the fences included)
/// always keep their newlines. A list item starts a line of its own and takes
/// its wrapped continuation lines, so a bulleted list stays a list in an
/// editor tooltip instead of running together into one sentence.
///
/// A fence is three or more backticks or tildes, as in CommonMark, and only a
/// run of the same character at least as long closes it. So a `~~~` block can
/// show a line of backticks, and the other way round, without the pass taking
/// it for the end of the block.
fn unwrap_paragraphs(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    // Whether the last line pushed is prose or a list item that the next prose
    // line continues.
    let mut open = false;
    // The character and length of the fence the pass is inside, if any.
    let mut fence: Option<(char, usize)> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        let marker = fence_marker(trimmed);
        if fence.is_some() || marker.is_some() {
            match (fence, marker) {
                (None, Some(opening)) => fence = Some(opening),
                (Some((c, len)), Some((d, run))) if c == d && run >= len => fence = None,
                _ => {}
            }
            out.push(line.to_string());
            open = false;
        } else if trimmed.is_empty() {
            out.push(String::new());
            open = false;
        } else if is_list_item(trimmed) || !open {
            out.push(line.to_string());
            open = true;
        } else if let Some(last) = out.last_mut() {
            last.push(' ');
            last.push_str(trimmed);
        }
    }
    out.join("\n")
}

/// The character and length of the fence a line starts with: three or more
/// backticks or tildes.
fn fence_marker(trimmed: &str) -> Option<(char, usize)> {
    let c = trimmed.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let run = trimmed.chars().take_while(|&d| d == c).count();
    (run >= 3).then_some((c, run))
}

/// `- x`, `* x` and `1. x`, which is every list marker the doc comments use.
fn is_list_item(trimmed: &str) -> bool {
    if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
        return true;
    }
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && trimmed[digits..].starts_with(". ")
}

/// Make the descriptions read well in an editor, everywhere in the schema, and
/// spell a single allowed value the way the schemas always have.
///
/// Rustdoc intra-doc links become plain text.
///
/// The doc comments are written for someone reading the source, so they use
/// `` [`PlacesFile::resolve_owner`] `` to link a Rust item. That renders as a
/// link in rustdoc and as literal brackets in an editor tooltip, pointing at a
/// name the reader of a TOML file has no way to look up. Stripping the
/// brackets keeps the sentence and drops the false affordance.
///
/// The lines of a paragraph are joined too: schemars 1 keeps the line breaks
/// of the doc comment, wrapped at the width of the source, and an editor that
/// shows `description` as plain text would wrap the tooltip there. A fenced
/// code block keeps its lines, since they are its content.
///
/// The descriptions are deliberately only tidied. Anything more (trimming to
/// the first paragraph, say) would throw away the parts worth hovering for,
/// like what `codegen = false` trades away.
///
/// A variant with a single value, a unit variant of an enum with doc comments,
/// is `"const": "x"` from schemars 1 where 0.8 wrote `"enum": ["x"]`. Both
/// mean the same in draft 7; the `enum` form is kept so an editor that offers
/// completions from `enum` only goes on offering these values.
fn tidy(root: &mut schemars::Schema) {
    fn clean(text: &str) -> String {
        let text = unwrap_paragraphs(text);
        let mut out = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some(start) = rest.find("[`") {
            let Some(end) = rest[start..].find("`]") else {
                break;
            };
            out.push_str(&rest[..start]);
            out.push('`');
            out.push_str(&rest[start + 2..start + end]);
            out.push('`');
            rest = &rest[start + end + 2..];
        }
        out.push_str(rest);
        out
    }

    // Walks the keys that hold subschemas, and only those: a `default` or an
    // `examples` value is data, and a `description` inside one is not ours.
    fn walk(node: &mut Value) {
        if let Some(object) = node.as_object_mut() {
            walk_object(object);
        }
    }

    fn walk_object(object: &mut serde_json::Map<String, Value>) {
        if !object.contains_key("enum") {
            if let Some(value) = object.remove("const") {
                object.insert("enum".to_string(), Value::Array(vec![value]));
            }
        }
        if let Some(Value::String(description)) = object.get_mut("description") {
            *description = clean(description);
        }
        // Keys whose value maps names to subschemas.
        for key in [
            "properties",
            "patternProperties",
            "dependentSchemas",
            "dependencies",
            "$defs",
            "definitions",
        ] {
            if let Some(Value::Object(subschemas)) = object.get_mut(key) {
                subschemas.values_mut().for_each(walk);
            }
        }
        // Keys whose value is one subschema. `items` is also in the list below
        // because draft 7 allows it to be an array of them (the tuple form).
        for key in [
            "additionalProperties",
            "additionalItems",
            "items",
            "propertyNames",
            "not",
            "if",
            "then",
            "else",
            "contains",
        ] {
            if let Some(subschema) = object.get_mut(key) {
                walk(subschema);
            }
        }
        // Keys whose value is a list of subschemas.
        for key in ["anyOf", "oneOf", "allOf", "prefixItems", "items"] {
            if let Some(Value::Array(subschemas)) = object.get_mut(key) {
                subschemas.iter_mut().for_each(walk);
            }
        }
    }

    if let Some(object) = root.as_object_mut() {
        walk_object(object);
    }
}

/// Every schema, in the order they are written.
pub fn all() -> Vec<Schema> {
    vec![
        build_map::<rbx_core::places::PlacesFile, rbx_core::places::Environment>(
            "rbxplace.toml",
            "rbxplace.schema.json",
            "Environment map shared by every rbx subcommand: env name to universe id, \
             the places under it, and the project owner. See https://rbx-forge.github.io/rbx-deploy/env/",
        ),
        build::<rbx_meta::config::Config>(
            "rbxmeta.toml",
            "rbxmeta.schema.json",
            "Universe and place metadata: name, description, devices, social links, \
             server fill, media, and per-env overlays. See https://rbx-forge.github.io/rbx-deploy/meta-config/",
        ),
        build_map::<rbx_config::config::ConfigsFile, rbx_config::config::EnvConfig>(
            "rbxconfig.toml",
            "rbxconfig.schema.json",
            "In-experience config entries per environment, published through the Open \
             Cloud Configs API. See https://rbx-forge.github.io/rbx-deploy/config/",
        ),
        // The plain builder, not `build_map`: `Templates` is two named arrays
        // of named fields with no `#[serde(flatten)]` anywhere, so schemars
        // sees all of it and there is no silently-empty table to patch in.
        build::<rbx_rtbf::model::Templates>(
            "rbxrtbf.toml",
            "rbxrtbf.schema.json",
            "Right-to-be-forgotten deletion templates: which data store keys and stores \
             hold a user's data, published through the Open Cloud Configs API. \
             `{UserId}` is case-sensitive and a pattern that matches nothing is accepted \
             by Roblox and deletes nothing. See https://rbx-forge.github.io/rbx-deploy/rtbf/",
        ),
        build::<rbx_shop::config::Config>(
            "rbxshop.toml",
            "rbxshop.schema.json",
            "Game passes, badges, and developer products: prices, icons, gift twins, \
             codegen output, and per-env overlays. See https://rbx-forge.github.io/rbx-deploy/shop-config/",
        ),
        // The one entry whose model is not what the CLI parses with, because
        // the CLI deliberately parses this file with nothing at all. See
        // `crate::engine_avatar` for why that is a considered exception rather
        // than a lapse, and why the schema is worth shipping anyway.
        build::<crate::engine_avatar::EngineAvatarSettings>(
            "rbxavatar.toml",
            "rbxavatar.schema.json",
            "The modern avatar rules, sent verbatim as `engineAvatarSettings`: rig, \
             animations, clothing, accessories, collisions and body scaling. Pointed \
             at by `game.engine_avatar_settings` in rbxmeta.toml. See https://rbx-forge.github.io/rbx-deploy/meta-config/ \
             \n\n\
             GUIDANCE, NOT VALIDATION. Roblox describes this field as an opaque JSON \
             string and publishes no schema for what is inside it, so nothing detects \
             drift here the way CI detects it for the other schemas in this folder: \
             they are regenerated from the models the CLI parses with and a stale one \
             fails the build, while this one is maintained by hand. Key names and \
             mode meanings were read from the Phoenix-CLI worked example on \
             2026-08-17. `additionalProperties` is open throughout, so a key Roblox \
             adds after that date is one your editor stays quiet about and `rbx meta` \
             sends anyway.",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Walk every subschema, including definitions, and hand each object
    /// schema to `check`.
    fn for_each_object(root: &schemars::Schema, mut check: impl FnMut(&str, &Value)) {
        if let Some(Value::Object(definitions)) = root.get("definitions") {
            for (name, schema) in definitions {
                check(name, schema);
            }
        }
        check("<root>", root.as_value());
    }

    /// The models that close on purpose, because the tool closes with them.
    ///
    /// `[badges.*]` and its per-env overlay carry
    /// `#[serde(deny_unknown_fields)]`: `create_gift` is documented right next
    /// to badges but only applies to passes and products, and swallowing it
    /// there would read as a no-op bug rather than an unsupported field.
    ///
    /// `[[key]]` and `[[store]]` in `rbxrtbf.toml` close for a sharper reason.
    /// A dropped key there is not a no-op: an ignored `scopes` leaves the
    /// template on the default `global` scope, an ignored `ordered` leaves it
    /// pointed at a standard store, and either way Roblox accepts the template
    /// and deletes nothing. That is the exact failure the crate exists to
    /// catch, so a misspelling has to stop at the parse.
    ///
    /// The rule below is "never stricter than the tool", not "never strict", so
    /// these are named here rather than dissolved by loosening the check, and
    /// the two `really_do_reject` tests hold the justification in place.
    const CLOSED_ON_PURPOSE: &[&str] = &[
        "BadgeConfig",
        "BadgeOverlay",
        "KeyTemplate",
        "StoreTemplate",
    ];

    /// The rule from the module docs of `main.rs`, as a test.
    ///
    /// Unknown keys are warned about and ignored, never rejected: a key from a
    /// newer release has to stay loadable, or adopting a field would mean
    /// upgrading every machine in the same instant (<https://rbx-forge.github.io/rbx-deploy/env/>). A schema
    /// that set `additionalProperties: false` anywhere would paint those keys
    /// red in the editor while the tool accepted them: stricter than the
    /// tool, which is worse than no schema, because it trains people to stop
    /// reading the squiggles.
    #[test]
    fn no_schema_rejects_an_unknown_key() {
        for schema in all() {
            for_each_object(&schema.body, |name, node| {
                let closed = node.get("additionalProperties") == Some(&Value::Bool(false));
                assert!(
                    !closed || CLOSED_ON_PURPOSE.contains(&name),
                    "{} / {name} closes additionalProperties; the tools warn on \
                     unknown keys rather than rejecting them",
                    schema.config_file
                );
            });
        }
    }

    /// The exemption above is only defensible while the tool is really that
    /// strict. If `deny_unknown_fields` ever comes off the badge models, this
    /// fails, and the schema has to open up with them.
    #[test]
    fn the_badge_tables_really_do_reject_an_unknown_key() {
        let closed = "[badges.Welcome]\nnot_a_badge_field = true\n";
        assert!(
            toml::from_str::<rbx_shop::config::Config>(closed).is_err(),
            "rbx shop rejects an unknown key under [badges.*], so its schema may too"
        );
        let open = "[passes.VIP]\nnot_a_pass_field = true\n";
        assert!(
            toml::from_str::<rbx_shop::config::Config>(open).is_ok(),
            "the neighbouring tables stay open, and so must their schemas"
        );
    }

    /// The same standard applied to the other exemption. A key silently
    /// dropped from a `[[key]]` table is a template Roblox stores and never
    /// matches, so the parse has to refuse it, and only then may the schema
    /// paint it red.
    #[test]
    fn the_rtbf_template_tables_really_do_reject_an_unknown_key() {
        let misspelled_scope = "[[key]]\nstore = \"Inventory\"\n\
                                pattern = \"User_{UserId}\"\nscopes = \"global\"\n";
        assert!(
            toml::from_str::<rbx_rtbf::model::Templates>(misspelled_scope).is_err(),
            "rbx rtbf rejects an unknown key under [[key]], so its schema may too"
        );
        let misspelled_pattern = "[[store]]\npatern = \"Player_{UserId}_Save\"\n";
        assert!(
            toml::from_str::<rbx_rtbf::model::Templates>(misspelled_pattern).is_err(),
            "rbx rtbf rejects an unknown key under [[store]], so its schema may too"
        );
        let known = "[[key]]\nstore = \"Inventory\"\npattern = \"User_{UserId}\"\n";
        assert!(
            toml::from_str::<rbx_rtbf::model::Templates>(known).is_ok(),
            "the fields the tool does know must still load"
        );
    }

    /// Every schema is valid JSON and carries the draft its consumers read.
    #[test]
    fn every_schema_declares_draft_07() {
        for schema in all() {
            let json = serde_json::to_value(&schema.body).expect("serialises");
            assert_eq!(
                json.get("$schema").and_then(|v| v.as_str()),
                Some("http://json-schema.org/draft-07/schema#"),
                "{} is not draft 7; taplo and Even Better TOML read draft 7",
                schema.config_file
            );
        }
    }

    /// The title is what an editor shows; it should name the file, not the
    /// Rust type that happens to model it.
    #[test]
    fn every_schema_is_titled_after_its_config_file() {
        for schema in all() {
            assert_eq!(
                schema.body.get("title").and_then(Value::as_str),
                Some(schema.config_file),
            );
        }
    }

    /// The payoff of deriving rather than hand-writing: the doc comments on
    /// the models become hover text. If descriptions stop coming through, the
    /// schemas still validate but the feature has quietly lost half its point.
    #[test]
    fn descriptions_survive_the_derive() {
        let places = all()
            .into_iter()
            .find(|s| s.config_file == "rbxplace.toml")
            .expect("rbxplace.toml is registered");
        let json = serde_json::to_string(&places.body).expect("serialises");
        assert!(
            json.contains("Per-place id map"),
            "the doc comment on Environment::places should reach the schema"
        );
    }

    /// The two files whose content is almost entirely unnamed tables must
    /// actually describe those tables.
    ///
    /// schemars emits nothing for a `#[serde(flatten)]`ed map, so the first
    /// version of these two schemas validated `[owner]` and `[codegen]` and
    /// silently accepted anything else: every `[dev]`, `[prod]` and their
    /// contents. It looked like a working schema and gave no completion and no
    /// type errors where users spend all their time. `build_map` is the fix
    /// and this is what keeps it.
    #[test]
    fn the_env_tables_are_validated() {
        for (file, definition) in [
            ("rbxplace.toml", "Environment"),
            ("rbxconfig.toml", "EnvConfig"),
        ] {
            let schema = all()
                .into_iter()
                .find(|s| s.config_file == file)
                .expect("registered");
            let json = serde_json::to_value(&schema.body).expect("serialises");
            assert_eq!(
                json.pointer("/additionalProperties/$ref")
                    .and_then(|v| v.as_str()),
                Some(format!("#/definitions/{definition}").as_str()),
                "{file}: an unnamed top-level table must validate as {definition}",
            );
        }
    }

    /// A rustdoc link is a dead end in an editor tooltip: it points at a Rust
    /// item the reader of a TOML file cannot look up.
    #[test]
    fn no_description_carries_rustdoc_link_syntax() {
        for schema in all() {
            let json = serde_json::to_string(&schema.body).expect("serialises");
            assert!(
                !json.contains("[`"),
                "{} still has rustdoc intra-doc links in its descriptions",
                schema.config_file
            );
        }
    }

    /// `[envs.<name>]` is a differential overlay, not another copy of the base
    /// table: every field optional, missing ones inherited. It has its own
    /// type, so it must reach the schema as its own definition rather than
    /// being collapsed into the base one.
    #[test]
    fn the_meta_env_overlay_is_its_own_shape() {
        let meta = all()
            .into_iter()
            .find(|s| s.config_file == "rbxmeta.toml")
            .expect("rbxmeta.toml is registered");
        let definitions = meta
            .body
            .get("definitions")
            .and_then(Value::as_object)
            .expect("rbxmeta.toml has definitions");
        assert!(
            definitions.contains_key("EnvOverlay"),
            "definitions: {:?}",
            definitions.keys().collect::<Vec<_>>()
        );

        // The base table requires nothing either, but the overlay is the one
        // whose whole contract is "everything optional".
        let overlay = definitions["EnvOverlay"]
            .as_object()
            .expect("EnvOverlay should be an object schema");
        let required = overlay
            .get("required")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        assert!(
            required.is_empty(),
            "an overlay field cannot be required: {required:?}"
        );
    }

    #[test]
    fn a_paragraph_is_joined_onto_one_line() {
        assert_eq!(
            unwrap_paragraphs(
                "one two
three four

next paragraph
wrapped"
            ),
            "one two three four

next paragraph wrapped"
        );
    }

    /// A fenced block with a blank line in it used to be cut at the blank line,
    /// and the half after it had its lines joined.
    #[test]
    fn a_fenced_block_keeps_its_lines_even_across_a_blank_line() {
        let text = "Intro line.

```toml
a = 1

b = 2
```

After
the fence.";
        assert_eq!(
            unwrap_paragraphs(text),
            "Intro line.

```toml
a = 1

b = 2
```

After the fence."
        );
    }

    /// A paragraph that leads into a fence without a blank line used to be
    /// kept as it was only if it started with the fence, so this one was
    /// flattened into a single line, fence and all.
    #[test]
    fn text_followed_directly_by_a_fence_keeps_the_fence_on_its_own_lines() {
        let text = "For example
like this:
```
x = 1
y = 2
```
and then
more prose.";
        assert_eq!(
            unwrap_paragraphs(text),
            "For example like this:
```
x = 1
y = 2
```
and then more prose."
        );
    }

    /// Only `` ``` `` fences used to be recognised, so a `~~~` block had its
    /// lines joined, and a line of backticks inside one ended it early.
    #[test]
    fn a_tilde_fence_keeps_its_lines_and_only_its_own_marker_closes_it() {
        let text = "Like this:
~~~toml
a = 1
```
b = 2
~~~
then
prose.";
        assert_eq!(
            unwrap_paragraphs(text),
            "Like this:
~~~toml
a = 1
```
b = 2
~~~
then prose."
        );
    }

    #[test]
    fn a_shorter_run_does_not_close_a_longer_fence() {
        let text = "````
```
inside
````
after
this";
        assert_eq!(
            unwrap_paragraphs(text),
            "````
```
inside
````
after this"
        );
    }

    #[test]
    fn list_items_stay_on_their_own_lines() {
        let text = "Choose one:
- first option
  that wraps
* second
1. third
2. fourth

Done.";
        assert_eq!(
            unwrap_paragraphs(text),
            "Choose one:
- first option that wraps
* second
1. third
2. fourth

Done."
        );
    }

    #[test]
    fn a_number_that_is_not_a_list_marker_is_prose() {
        assert!(is_list_item("12. twelve"));
        assert!(!is_list_item("1.5 is a number"));
        assert!(!is_list_item("-5 is a number"));
        assert_eq!(
            unwrap_paragraphs(
                "up to
1.5 times"
            ),
            "up to 1.5 times"
        );
    }

    /// `tidy` has to reach every key that holds a subschema, or a rustdoc link
    /// in a description there survives to the editor.
    #[test]
    fn tidy_reaches_every_subschema_but_not_data() {
        let link = "see [`Thing`]
for more";
        let tidied = "see `Thing` for more";
        let described = || serde_json::json!({ "description": link });
        let mut root = schemars::Schema::try_from(serde_json::json!({
            "$defs": { "d": described() },
            "definitions": { "d": described() },
            "patternProperties": { "^x": described() },
            "dependentSchemas": { "k": described() },
            "propertyNames": described(),
            "not": described(),
            "if": described(),
            "then": described(),
            "else": described(),
            "contains": described(),
            "additionalItems": described(),
            "prefixItems": [described()],
            "items": [described()],
            "allOf": [{ "properties": { "p": { "items": described() } } }],
            "default": { "description": link },
            "examples": [{ "description": link }],
        }))
        .expect("an object is a schema");
        tidy(&mut root);
        let json = root.to_value();

        for pointer in [
            "/$defs/d",
            "/definitions/d",
            "/patternProperties/^x",
            "/dependentSchemas/k",
            "/propertyNames",
            "/not",
            "/if",
            "/then",
            "/else",
            "/contains",
            "/additionalItems",
            "/prefixItems/0",
            "/items/0",
            "/allOf/0/properties/p/items",
        ] {
            assert_eq!(
                json.pointer(&format!("{pointer}/description"))
                    .and_then(Value::as_str),
                Some(tidied),
                "{pointer} was not tidied"
            );
        }
        assert_eq!(
            json.pointer("/default/description").and_then(Value::as_str),
            Some(link),
            "a default is data and is left alone"
        );
        assert_eq!(
            json.pointer("/examples/0/description")
                .and_then(Value::as_str),
            Some(link),
            "an example is data and is left alone"
        );
    }
}
