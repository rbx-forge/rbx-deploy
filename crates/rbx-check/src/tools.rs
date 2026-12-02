//! One state-gathering pass per tool.
//!
//! Every probe here answers the same question: does what this repo declares
//! still match what it recorded, and returns [`ToolReport`]s rather than
//! printing. Nothing here calls another command.
//!
//! The reason not to compose is stdout, not exit codes: every per-tool check
//! now returns `Err(Drift)` on drift, but they all print as they decide, and
//! under `--json` stdout belongs to the document: a probe that shelled into
//! them would emit something `jq` cannot read. A row also carries more than a
//! status: an env label, a summary and per-change details, none of which
//! survive a process exit code.
//!
//! So each probe rebuilds the comparison from the same public pieces the
//! command uses: the renderers and plan builders themselves, not a
//! re-description of them. No check body is called from here; see
//! `docs/check.md`.

use std::path::Path;

use anyhow::Result;
use rbx_core::env::DEFAULT_ENV;
use rbx_core::generated::{compare, GeneratedFile, Verdict};
use rbx_core::places::PlacesFile;
use rbx_core::GlobalFlags;
use rbx_rtbf::config::Loaded;
use rbx_rtbf::model::Templates;

use crate::report::{Outcome, ToolReport};

/// Compare rendered files against disk and describe the result.
///
/// The generated-file checks are a byte comparison, so the verdict is the same
/// one `CheckReport` reaches: computed here only because `CheckReport::finish`
/// prints as it decides, and stdout is not always ours to write to.
fn compare_generated(
    files: &[GeneratedFile],
    stale: &[std::path::PathBuf],
) -> (Outcome, String, Vec<String>) {
    let mut details = Vec::new();

    for file in files {
        match compare(&file.content, &file.path) {
            Ok(verdict) if !verdict.is_drift() => {}
            Ok(Verdict::Missing) => details.push(format!("{}: missing", file.path.display())),
            Ok(Verdict::Formatting) => details.push(format!(
                "{}: whitespace only: something else is rewriting this file \
                 (a formatter, or an editor trimming on save). Regenerating will not stop it.",
                file.path.display()
            )),
            Ok(Verdict::Differs(diff)) => details.push(format!(
                "{}: differs at line {}",
                file.path.display(),
                diff.line
            )),
            Ok(Verdict::Match) => {}
            // `compare` cannot return this today: `Stale` is recorded by the
            // caller that knows a file is left over, never by a byte
            // comparison. It is mapped rather than ignored because
            // `Stale::is_drift()` is true, so a future `compare` that started
            // returning it would otherwise have its drift swallowed here by an
            // arm that reads as "nothing to report". Same wording as the
            // `stale` loop below: one verdict, one meaning.
            Ok(Verdict::Stale) => details.push(stale_detail(&file.path)),
            Err(err) => return (Outcome::Error, one_line(&err), Vec::new()),
        }
    }
    // A leftover module from a deleted env is drift too: it still looks
    // generated, and game code can still require it.
    for path in stale {
        details.push(stale_detail(path));
    }

    if details.is_empty() {
        let count = files.len();
        return (
            Outcome::Clean,
            format!(
                "{count} generated file{} up to date",
                if count == 1 { "" } else { "s" }
            ),
            Vec::new(),
        );
    }
    let drifted = details.len();
    (
        Outcome::Drift,
        format!(
            "{drifted} generated file{} no longer match{}",
            if drifted == 1 { "" } else { "s" },
            if drifted == 1 { "es" } else { "" }
        ),
        details,
    )
}

/// What a file the current inputs no longer produce reads as in the report.
fn stale_detail(path: &Path) -> String {
    format!("{}: not produced by the current inputs", path.display())
}

/// Collapse an error to a single line: a summary column that wraps is not a
/// summary. The full text is still printed by whatever produced it.
///
/// The whole chain, not the outermost context: a context says which call
/// failed, and only the cause under it says what Roblox answered, so the row
/// would otherwise read "reading the universe" and nothing else.
fn one_line(err: &anyhow::Error) -> String {
    let text = format!("{err:#}");
    match text.split('\n').next() {
        Some(first) if !first.trim().is_empty() => first.trim().to_string(),
        _ => text.trim().to_string(),
    }
}

/// The env label to show for a target. `None` means the tool's standalone
/// block, which every tool records under the `default` section name.
fn env_label(env: Option<&str>) -> String {
    env.unwrap_or(DEFAULT_ENV).to_string()
}

// ---------------------------------------------------------------------------
// env / rbxplace.toml
// ---------------------------------------------------------------------------

/// The comparison `rbx env codegen --check` runs.
///
/// Offline and credential-free by construction: it re-renders from
/// `rbxplace.toml` and compares bytes.
pub fn env(places_path: &Path) -> Vec<ToolReport> {
    let places = match PlacesFile::load(places_path) {
        Ok(p) => p,
        Err(err) => {
            return vec![ToolReport::new(
                "env",
                "codegen",
                Outcome::Error,
                one_line(&err),
            )]
        }
    };

    // Not every repo generates the module, and `codegen` bails when there
    // is nowhere to write. "Not configured" is not a failing check.
    if places
        .codegen
        .as_ref()
        .and_then(|c| c.output.as_ref())
        .is_none()
    {
        return vec![ToolReport::new(
            "env",
            "codegen",
            Outcome::Skipped,
            "no [codegen].output in rbxplace.toml",
        )];
    }

    let out_path = match rbx_env::resolve_env_module_out(&places, None, places_path) {
        Ok(p) => p,
        Err(err) => {
            return vec![ToolReport::new(
                "env",
                "codegen",
                Outcome::Error,
                one_line(&err),
            )]
        }
    };
    let file = match rbx_env::render_env_module(&places, &out_path) {
        Ok(f) => f,
        Err(err) => {
            return vec![ToolReport::new(
                "env",
                "codegen",
                Outcome::Error,
                one_line(&err),
            )]
        }
    };

    let (outcome, summary, mut details) = compare_generated(std::slice::from_ref(&file), &[]);

    // The one cause where regenerating is the wrong move: an ignored key is
    // one this binary did not apply, so the render just compared against is
    // itself the misreading. `codegen --check` carries the same caveat.
    if outcome == Outcome::Drift && !places.unknown.is_empty() {
        details.push(format!(
            "{} key{} in {} ignored, if one of them was meant to change what is generated, \
             the committed file may be the correct side and regenerating would bake the \
             misreading in. Upgrade rbx, or fix the spelling, first.",
            places.unknown.len(),
            if places.unknown.len() == 1 {
                " is"
            } else {
                "s are"
            },
            places_path.display(),
        ));
    }

    vec![ToolReport::new("env", "codegen", outcome, summary).details(details)]
}

/// The start place on file against the one Roblox reports.
///
/// The one online question about `rbxplace.toml`, kept out of `codegen` so
/// that check stays offline: the module is generated from the file, and this
/// row is what says whether the file is still right. The listing it reads
/// answers without any credential, so no key is asked for.
///
/// No row without `--env`, and none for an env with no places: `rbxplace.toml`
/// has no standalone block, and an env used at universe scope has no start
/// place to be wrong about. A skipped row for either would be noise in every
/// plain `rbx check`.
pub async fn env_root(
    places_path: &Path,
    envs: &[Option<String>],
    offline: bool,
    develop: &rbx_core::api::ApiBase,
) -> Vec<ToolReport> {
    // A file that does not load is already the `codegen` row's error.
    let Ok(places) = PlacesFile::load(places_path) else {
        return Vec::new();
    };
    let targets: Vec<(&str, &rbx_core::places::Environment)> = envs
        .iter()
        .flatten()
        .filter_map(|name| Some((name.as_str(), places.get(name).ok()?)))
        .filter(|(_, entry)| !entry.places.is_empty())
        .collect();

    let row = |outcome: Outcome, summary: String, env: &str| {
        ToolReport::new("env", "root", outcome, summary).env(env)
    };

    if offline {
        return targets
            .into_iter()
            .map(|(env, _)| {
                row(
                    Outcome::Skipped,
                    "--offline: reading the start place needs the network".into(),
                    env,
                )
            })
            .collect();
    }

    let client = rbx_core::api::build_client();
    let mut reports = Vec::new();
    for (env, entry) in targets {
        let roblox = match rbx_core::universe::root_place_id(
            &client,
            develop,
            None,
            entry.universe_id,
        )
        .await
        {
            Ok(id) => id,
            Err(err) => {
                reports.push(row(Outcome::Error, one_line(&err), env));
                continue;
            }
        };

        reports.push(match entry.root_place() {
            Some((name, id)) if id == roblox => {
                row(Outcome::Clean, format!("start place is {name}"), env)
            }
            on_file => {
                let summary = match on_file {
                    Some((name, id)) => {
                        format!("start place on file is {name} ({id}), Roblox's is {roblox}")
                    }
                    None => format!("no start place on file, Roblox's is {roblox}"),
                };
                let listed = entry
                    .places
                    .iter()
                    .filter(|(_, id)| **id == roblox)
                    .map(|(key, _)| key.as_str())
                    .min();
                let fix = match listed {
                    Some(key) => format!("set root = \"{key}\" under [{env}] in rbxplace.toml"),
                    None => format!(
                        "place {roblox} is not under [{env}.places]: add it, then set root to \
                         its key"
                    ),
                };
                row(Outcome::Drift, summary, env).details(vec![fix])
            }
        });
    }
    reports
}

// ---------------------------------------------------------------------------
// shop / rbxshop.toml
// ---------------------------------------------------------------------------

pub fn shop(config_path: &Path, envs: &[Option<String>], global: &GlobalFlags) -> Vec<ToolReport> {
    use rbx_shop::config::Config;
    use rbx_shop::diff::{build_sync_plan, Counts};
    use rbx_shop::lockfile::{EnvLock, Lockfile, LOCKFILE_NAME};

    let mut reports = Vec::new();
    let config_dir = config_path.parent().unwrap_or(Path::new("."));

    let config = match Config::load_merged(config_path) {
        Ok(c) => c,
        Err(err) => {
            return vec![ToolReport::new(
                "shop",
                "lockfile",
                Outcome::Error,
                one_line(&err),
            )]
        }
    };

    let lockfile_path = config_dir.join(LOCKFILE_NAME);
    let lockfile = if lockfile_path.exists() {
        match Lockfile::load(&lockfile_path) {
            Ok(l) => l,
            Err(err) => {
                return vec![ToolReport::new(
                    "shop",
                    "lockfile",
                    Outcome::Error,
                    one_line(&err),
                )]
            }
        }
    } else {
        Lockfile::default()
    };

    for env in envs {
        let label = env_label(env.as_deref());
        let resolved = match config.resolve_env(env.as_deref()) {
            Ok(r) => r,
            Err(err) => {
                reports.push(
                    ToolReport::new("shop", "lockfile", Outcome::Error, one_line(&err)).env(&label),
                );
                continue;
            }
        };

        if let Err(err) = Config::validate_icon_paths(&resolved, config_dir) {
            reports.push(
                ToolReport::new("shop", "lockfile", Outcome::Error, one_line(&err)).env(&label),
            );
            continue;
        }

        let default_lock = EnvLock::default();
        let env_lock = lockfile.env(&label).unwrap_or(&default_lock);

        // `shop sync` refuses this, so reading it as clean would approve a run
        // that cannot happen, and comparing against another universe's ids
        // would say nothing. An env that does not resolve is reported elsewhere.
        let target = env
            .as_deref()
            .and_then(|e| resolve_universe(global, e).ok());
        if target.is_some_and(|universe| env_lock.tracks_another_universe(universe)) {
            reports.push(
                ToolReport::new(
                    "shop",
                    "lockfile",
                    Outcome::Drift,
                    format!(
                        "lockfile tracks another universe ({}): `rbx shop pull` if the env moved",
                        env_lock.universe_id
                    ),
                )
                .env(&label),
            );
            continue;
        }

        let plan = match build_sync_plan(&resolved, env_lock, config_dir) {
            Ok(p) => p,
            Err(err) => {
                reports.push(
                    ToolReport::new("shop", "lockfile", Outcome::Error, one_line(&err)).env(&label),
                );
                continue;
            }
        };

        let Counts {
            creates, updates, ..
        } = plan.counts();
        let undeclared = plan.undeclared.len();
        let report = if creates == 0 && updates == 0 && undeclared == 0 {
            ToolReport::new("shop", "lockfile", Outcome::Clean, "everything in sync")
        } else if creates == 0 && updates == 0 {
            ToolReport::new(
                "shop",
                "lockfile",
                Outcome::Drift,
                format!("{undeclared} no longer declared: run `rbx shop forget`"),
            )
        } else {
            ToolReport::new(
                "shop",
                "lockfile",
                Outcome::Drift,
                format!("{creates} to create, {updates} to update: run `rbx shop sync`"),
            )
        };
        reports.push(report.env(&label).details(plan.undeclared.clone()));
    }

    reports.push(shop_codegen(&config, &lockfile, config_dir, &lockfile_path));
    reports
}

/// The comparison `rbx shop codegen --check` runs.
fn shop_codegen(
    config: &rbx_shop::config::Config,
    lockfile: &rbx_shop::lockfile::Lockfile,
    config_dir: &Path,
    lockfile_path: &Path,
) -> ToolReport {
    if config.codegen.output.is_none() {
        return ToolReport::new(
            "shop",
            "codegen",
            Outcome::Skipped,
            "no [codegen].output in rbxshop.toml",
        );
    }
    // Codegen reads asset ids out of the lockfile, so without one there is
    // nothing it could have generated, and nothing to have drifted.
    if !lockfile_path.exists() {
        return ToolReport::new(
            "shop",
            "codegen",
            Outcome::Skipped,
            "no lockfile yet: run `rbx shop sync` once",
        );
    }

    match rbx_shop::codegen::plan(config, lockfile, config_dir) {
        Err(err) => ToolReport::new("shop", "codegen", Outcome::Error, one_line(&err)),
        Ok(None) => ToolReport::new(
            "shop",
            "codegen",
            Outcome::Skipped,
            "no envs in the lockfile yet: run `rbx shop sync` once",
        ),
        Ok(Some(plan)) => {
            let (outcome, summary, details) = compare_generated(&plan.files, &plan.stale);
            ToolReport::new("shop", "codegen", outcome, summary).details(details)
        }
    }
}

/// `shop/live`: Roblox against the lockfile, per env. See `rbx_shop::live`
/// for why the lockfile and not the config.
pub async fn shop_live(
    config_path: &Path,
    envs: &[Option<String>],
    global: &GlobalFlags,
    offline: bool,
) -> Vec<ToolReport> {
    use rbx_shop::lockfile::{EnvLock, Lockfile, LOCKFILE_NAME};

    if offline {
        return vec![ToolReport::new(
            "shop",
            "live",
            Outcome::Skipped,
            "--offline: comparing against Roblox needs an API key",
        )];
    }

    // No lockfile, or no section for an env, compares with an empty one
    // rather than skipping: a universe never synced is clean when it is
    // empty, and every pass, product or badge made by hand in it is named.
    let lockfile_path = config_path
        .parent()
        .unwrap_or(Path::new("."))
        .join(LOCKFILE_NAME);
    let lockfile = if lockfile_path.exists() {
        match Lockfile::load(&lockfile_path) {
            Ok(l) => l,
            Err(err) => {
                return vec![ToolReport::new(
                    "shop",
                    "live",
                    Outcome::Error,
                    one_line(&err),
                )]
            }
        }
    } else {
        Lockfile::default()
    };
    // The universe of the standalone block, for an env with no section.
    let experience = rbx_shop::config::Config::load_merged(config_path)
        .ok()
        .and_then(|config| config.experience)
        .map(|experience| experience.universe_id);

    let mut reports = Vec::new();
    for env in envs {
        let label = env_label(env.as_deref());
        let empty;
        let env_lock = match lockfile.env(&label) {
            Some(env_lock) => env_lock,
            None => {
                let universe = global
                    .universe_id
                    .or_else(|| {
                        env.as_deref()
                            .and_then(|e| resolve_universe(global, e).ok())
                    })
                    .or(experience);
                let Some(universe_id) = universe else {
                    reports.push(
                        ToolReport::new(
                            "shop",
                            "live",
                            Outcome::Skipped,
                            "no universe to compare: pass --env, or set [experience] in rbxshop.toml",
                        )
                        .env(&label),
                    );
                    continue;
                };
                empty = EnvLock {
                    universe_id,
                    ..Default::default()
                };
                &empty
            }
        };
        // `shop/lockfile` reports a section recorded for another universe;
        // comparing that universe with Roblox would answer the wrong question.
        let target = env
            .as_deref()
            .and_then(|e| resolve_universe(global, e).ok());
        if target.is_some_and(|universe| env_lock.tracks_another_universe(universe)) {
            reports.push(
                ToolReport::new(
                    "shop",
                    "live",
                    Outcome::Skipped,
                    "the lockfile tracks another universe: see shop/lockfile",
                )
                .env(&label),
            );
            continue;
        }
        let Some(key) = global.api_key.clone() else {
            reports.push(
                ToolReport::new(
                    "shop",
                    "live",
                    Outcome::Error,
                    "no API key: pass --api-key, set RBX_API_KEY, or run with --offline",
                )
                .env(&label),
            );
            continue;
        };

        let report = match rbx_shop::live::compare(key, env_lock).await {
            Ok(live) => compared_row("shop", live.differences, live.not_compared),
            Err(err) => ToolReport::new("shop", "live", Outcome::Error, one_line(&err)),
        };
        reports.push(report.env(&label));
    }
    reports
}

/// The row a `live` check reports: drift with each difference, or clean, and
/// either way what it did not compare, so a clean row is never read as more.
///
/// The summary names no fix, unlike the `lockfile` rows: which one applies
/// depends on the difference. A changed value is brought in by `pull` or
/// replaced by `sync --overwrite-newer`, and a resource made by hand can only
/// be adopted.
fn compared_row(
    tool: &'static str,
    differences: Vec<String>,
    not_compared: Vec<String>,
) -> ToolReport {
    let not_compared = not_compared
        .into_iter()
        .map(|line| format!("not compared: {line}"));
    if differences.is_empty() {
        ToolReport::new(tool, "live", Outcome::Clean, "matches the lockfile")
            .details(not_compared.collect::<Vec<String>>())
    } else {
        let n = differences.len();
        ToolReport::new(
            tool,
            "live",
            Outcome::Drift,
            format!(
                "{n} difference{} on Roblox since the last sync or pull",
                if n == 1 { "" } else { "s" }
            ),
        )
        .details(
            differences
                .into_iter()
                .chain(not_compared)
                .collect::<Vec<String>>(),
        )
    }
}

// ---------------------------------------------------------------------------
// meta / rbxmeta.toml
// ---------------------------------------------------------------------------

pub fn meta(config_path: &Path, envs: &[Option<String>]) -> Vec<ToolReport> {
    use rbx_meta::config::Config;
    use rbx_meta::diff::build_plan;
    use rbx_meta::lockfile::{Lockfile, LOCKFILE_NAME};

    let config_dir = config_path.parent().unwrap_or(Path::new(".")).to_path_buf();

    let config = match Config::load(config_path) {
        Ok(c) => c,
        Err(err) => {
            return vec![ToolReport::new(
                "meta",
                "lockfile",
                Outcome::Error,
                one_line(&err),
            )]
        }
    };

    let lockfile = match Lockfile::load(&config_dir.join(LOCKFILE_NAME)) {
        Ok(l) => l,
        Err(err) => {
            return vec![ToolReport::new(
                "meta",
                "lockfile",
                Outcome::Error,
                one_line(&err),
            )]
        }
    };

    let mut reports = Vec::new();
    for env in envs {
        let label = env_label(env.as_deref());
        let (game, media) = config.resolve_env(Some(&label));

        if let Err(err) = Config::validate_invariants(&game)
            .and_then(|()| config.validate_audience(Some(label.as_str())))
        {
            reports.push(
                ToolReport::new("meta", "lockfile", Outcome::Error, one_line(&err)).env(&label),
            );
            continue;
        }
        if let Err(err) = Config::validate_media_paths(&media, &config_dir) {
            reports.push(
                ToolReport::new("meta", "lockfile", Outcome::Error, one_line(&err)).env(&label),
            );
            continue;
        }

        let env_lock = lockfile.env_view(&label);
        let plan = match build_plan(&game, &media, &env_lock.game, &env_lock.media, &config_dir) {
            Ok(p) => p,
            Err(err) => {
                reports.push(
                    ToolReport::new("meta", "lockfile", Outcome::Error, one_line(&err)).env(&label),
                );
                continue;
            }
        };

        let report = if plan.is_empty() {
            ToolReport::new("meta", "lockfile", Outcome::Clean, "everything in sync")
        } else {
            ToolReport::new(
                "meta",
                "lockfile",
                Outcome::Drift,
                format!(
                    "{} pending change{}: run `rbx meta sync`",
                    meta_change_count(&plan),
                    if meta_change_count(&plan) == 1 {
                        ""
                    } else {
                        "s"
                    }
                ),
            )
            .details(meta_change_descriptions(&plan))
        };
        reports.push(report.env(&label));
    }
    reports
}

/// `meta/live`: Roblox against the lockfile, per env. See `rbx_meta::live`
/// for why the lockfile and not the config.
pub async fn meta_live(
    config_path: &Path,
    envs: &[Option<String>],
    global: &GlobalFlags,
    offline: bool,
) -> Vec<ToolReport> {
    use rbx_meta::lockfile::{Lockfile, LOCKFILE_NAME};

    if offline {
        return vec![ToolReport::new(
            "meta",
            "live",
            Outcome::Skipped,
            "--offline: comparing against Roblox needs an API key",
        )];
    }

    let config_dir = config_path.parent().unwrap_or(Path::new("."));
    let lockfile = match Lockfile::load(&config_dir.join(LOCKFILE_NAME)) {
        Ok(l) => l,
        Err(err) => {
            return vec![ToolReport::new(
                "meta",
                "live",
                Outcome::Error,
                one_line(&err),
            )]
        }
    };

    // `rbx check` never prompts, so the cookie is the one passed, or a
    // signed-in Studio under `--auto-cookie`, and nothing is asked for.
    let cookie = rbx_core::env::resolve_cookie(
        global.cookie.as_deref(),
        global.no_auto_cookie || !global.auto_cookie,
        global.auto_cookie,
    );

    let mut reports = Vec::new();
    for env in envs {
        let label = env_label(env.as_deref());
        let Some(env_lock) = lockfile.envs.get(&label) else {
            reports.push(
                ToolReport::new(
                    "meta",
                    "live",
                    Outcome::Skipped,
                    "nothing synced or pulled for this env yet",
                )
                .env(&label),
            );
            continue;
        };
        let Some(key) = global.api_key.clone() else {
            reports.push(
                ToolReport::new(
                    "meta",
                    "live",
                    Outcome::Error,
                    "no API key: pass --api-key, set RBX_API_KEY, or run with --offline",
                )
                .env(&label),
            );
            continue;
        };

        let report = match rbx_meta::live::compare(key, cookie.clone(), env_lock).await {
            Ok(live) => compared_row("meta", live.differences, live.not_compared),
            Err(err) => ToolReport::new("meta", "live", Outcome::Error, one_line(&err)),
        };
        reports.push(report.env(&label));
    }
    reports
}

fn meta_change_count(plan: &rbx_meta::diff::SyncPlan) -> usize {
    meta_change_descriptions(plan).len()
}

/// The plan's own descriptions, which the tool already writes for humans.
/// Reusing them keeps one wording for one change.
fn meta_change_descriptions(plan: &rbx_meta::diff::SyncPlan) -> Vec<String> {
    let mut out = Vec::new();
    for patch in [&plan.universe_patch].into_iter().flatten() {
        out.extend(patch.descriptions.iter().cloned());
    }
    for patch in [&plan.place_patch].into_iter().flatten() {
        out.extend(patch.descriptions.iter().cloned());
    }
    for patch in [&plan.place_legacy_patch].into_iter().flatten() {
        out.extend(patch.descriptions.iter().cloned());
    }
    for patch in [&plan.universe_legacy_patch].into_iter().flatten() {
        out.extend(patch.descriptions.iter().cloned());
    }
    if let Some(v) = &plan.visibility_change {
        out.push(format!("visibility: → {v}"));
    }
    if let Some(b) = plan.beta_mode_change {
        out.push(format!("beta_mode: → {b}"));
    }
    out.extend(plan.icon.describe());
    for id in &plan.thumbnails.deletes {
        out.push(format!("thumbnail: delete image {id}"));
    }
    for upload in &plan.thumbnails.uploads {
        out.push(format!("thumbnail: upload {}", upload.path.display()));
    }
    if plan.thumbnails.needs_reorder {
        out.push("thumbnails: reorder to match config order".to_string());
    }
    out
}

// ---------------------------------------------------------------------------
// config / rbxconfig.toml
// ---------------------------------------------------------------------------

/// The one remote check: local entries against the live config on Roblox.
pub async fn config(
    config_path: &Path,
    envs: &[Option<String>],
    global: &GlobalFlags,
    offline: bool,
) -> Vec<ToolReport> {
    use rbx_config::config::ConfigsFile;
    use rbx_config::diff::Diff;
    use rbx_core::api::ConfigsClient;

    if offline {
        return vec![ToolReport::new(
            "config",
            "live",
            Outcome::Skipped,
            "--offline: comparing against Roblox needs an API key",
        )];
    }

    let local = match ConfigsFile::load(config_path) {
        Ok(c) => c,
        Err(err) => {
            return vec![ToolReport::new(
                "config",
                "live",
                Outcome::Error,
                one_line(&err),
            )]
        }
    };

    // The repository comes from the file, which is the only source there is
    // here: `rbx check` takes no `--repository`, and reading the wrong
    // repository would report drift against a config these entries never
    // described.
    let repository = match local.declared_repository() {
        Ok(declared) => declared.unwrap_or_default(),
        Err(err) => {
            return vec![ToolReport::new(
                "config",
                "live",
                Outcome::Error,
                one_line(&err),
            )]
        }
    };

    // Built up front so the key is read once, but not *demanded* until an env
    // has something to compare: see the gates below.
    let client = global
        .api_key
        .clone()
        .map(|key| ConfigsClient::new(key, repository));

    let mut reports = Vec::new();
    for env in envs {
        // rbxconfig.toml is env-keyed with no standalone fallback, so there is
        // no meaningful target without a named env.
        let Some(name) = env.as_deref() else {
            reports.push(ToolReport::new(
                "config",
                "live",
                Outcome::Skipped,
                "no --env: rbxconfig.toml is env-keyed, pass --env <name> or --env all",
            ));
            continue;
        };

        if !local.environments.contains_key(name) {
            reports.push(
                ToolReport::new(
                    "config",
                    "live",
                    Outcome::Skipped,
                    format!("no [{name}] section in rbxconfig.toml"),
                )
                .env(name),
            );
            continue;
        }

        // Only now is a key actually needed. Asking for one before the gates
        // above turned a run that would have skipped into an exit 1, which
        // pushes a keyless pre-commit hook onto `--offline` for nothing.
        let Some(client) = client.as_ref() else {
            reports.push(
                ToolReport::new(
                    "config",
                    "live",
                    Outcome::Error,
                    "no API key: pass --api-key, set RBX_API_KEY, or run with --offline",
                )
                .env(name),
            );
            continue;
        };

        let universe_id = match resolve_universe(global, name) {
            Ok(id) => id,
            Err(err) => {
                reports.push(
                    ToolReport::new("config", "live", Outcome::Error, one_line(&err)).env(name),
                );
                continue;
            }
        };

        let entries = match local.entries_as_json(name) {
            Ok(e) => e,
            Err(err) => {
                reports.push(
                    ToolReport::new("config", "live", Outcome::Error, one_line(&err)).env(name),
                );
                continue;
            }
        };

        let snapshot = match client.get_config(universe_id).await {
            Ok(s) => s,
            Err(err) => {
                reports.push(
                    ToolReport::new("config", "live", Outcome::Error, one_line(&err)).env(name),
                );
                continue;
            }
        };

        let diff = Diff::compute(&entries, &snapshot.entries);
        let report = if diff.is_empty() {
            ToolReport::new("config", "live", Outcome::Clean, "local matches live")
        } else {
            ToolReport::new(
                "config",
                "live",
                Outcome::Drift,
                format!(
                    "{} entr{} differ{}: run `rbx config sync --env {name}`",
                    diff.changes.len(),
                    if diff.changes.len() == 1 { "y" } else { "ies" },
                    if diff.changes.len() == 1 { "s" } else { "" },
                ),
            )
            .details(
                diff.changes
                    .iter()
                    .map(|c| c.key.clone())
                    .collect::<Vec<_>>(),
            )
        };
        reports.push(report.env(name));
    }
    reports
}

fn resolve_universe(global: &GlobalFlags, env: &str) -> Result<u64> {
    if let Some(id) = global.universe_id {
        return Ok(id);
    }
    rbx_core::places::resolve_universe_id(&global.places, env)
}

// ---------------------------------------------------------------------------
// rtbf / rbxrtbf.toml
// ---------------------------------------------------------------------------

/// Two rows, because the two halves of this tool fail differently.
///
/// Every rule in `rbxrtbf.toml` (the case of `{UserId}`, a pattern carrying no
/// token at all, the template ceiling) is decidable from the file alone, and
/// the mistakes it catches are precisely the ones Roblox accepts, stores, and
/// then silently never matches. A check that needs no credential must not ask
/// for one, so that half is its own row and it runs under `--offline`. The
/// comparison against the published set is the half that needs the network.
pub async fn rtbf(config_path: &Path, global: &GlobalFlags, offline: bool) -> Vec<ToolReport> {
    // Loaded once for both rows: the local row reports the parse failure, and
    // the live row has nothing to compare without the file either.
    let declared = rbx_rtbf::config::load(config_path);

    let mut reports = vec![rtbf_templates(config_path, declared.as_ref())];
    reports.extend(rtbf_live(declared.as_ref(), global, offline).await);
    reports
}

/// A row for the local half. The tool and check names are written once here
/// rather than at each of the ten `ToolReport::new` calls below, because they
/// are the `--json` contract and a typo in one of them is a row a filter
/// silently stops matching.
fn templates_row(outcome: Outcome, summary: impl Into<String>) -> ToolReport {
    ToolReport::new("rtbf", "templates", outcome, summary)
}

/// A row for the remote half.
fn live_row(outcome: Outcome, summary: impl Into<String>) -> ToolReport {
    ToolReport::new("rtbf", "live", outcome, summary)
}

/// The local half: does the file declare templates that could ever match.
fn rtbf_templates(path: &Path, declared: Result<&Loaded, &anyhow::Error>) -> ToolReport {
    let loaded = match declared {
        Ok(loaded) => loaded,
        Err(err) => return templates_row(Outcome::Error, one_line(err)),
    };
    let templates = &loaded.templates;

    if let Err(err) = templates.validate() {
        return templates_row(Outcome::Error, one_line(&err));
    }

    // Before the clean row below, because it is the one case where an empty
    // declaration is not a decision: `[[keys]]` (the plural) parses to nothing
    // and `sync --yes` would publish that over every template the universe
    // had. `Error` rather than `Drift`: nothing here disagrees with Roblox,
    // the tool simply cannot answer what this file meant to declare.
    if let Err(err) = loaded.refuse_if_emptied_by_a_typo(path) {
        return templates_row(Outcome::Error, one_line(&err));
    }

    // Not drift. A universe that stores no user data has nothing to declare,
    // and an empty file is how you say so: `sync` publishes it and clears
    // whatever was there. Named out loud so it is not read as a file that was
    // never filled in.
    if templates.is_empty() {
        return templates_row(
            Outcome::Clean,
            "no templates declared: nothing here claims to hold user data",
        );
    }

    templates_row(
        Outcome::Clean,
        format!(
            "{} template{} valid",
            templates.total(),
            if templates.total() == 1 { "" } else { "s" }
        ),
    )
}

/// The remote half: does the file match what Roblox is serving.
async fn rtbf_live(
    declared: Result<&Loaded, &anyhow::Error>,
    global: &GlobalFlags,
    offline: bool,
) -> Vec<ToolReport> {
    use rbx_core::api::{ConfigsClient, Repository};

    if offline {
        return vec![live_row(
            Outcome::Skipped,
            "--offline: comparing against Roblox needs an API key",
        )];
    }

    // The parse failure is already the local row's verdict. Repeating it here
    // would count one broken file as two failures, and the second copy says
    // nothing the first did not.
    let Ok(loaded) = declared else {
        return vec![live_row(
            Outcome::Skipped,
            "rbxrtbf.toml did not load: see the rtbf/templates row",
        )];
    };
    // The comparison is against what this build can read. A declaration a typo
    // emptied still drifts loudly here, which is the answer this row owes: the
    // refusal is the local row's job.
    let declared = &loaded.templates;

    // `rbxrtbf.toml` is not env-keyed, so unlike `rbxconfig.toml` a bare
    // `--universe-id` is already a complete target: there is no section for an
    // env name to select. `--env all` compares the one declaration against
    // each universe, which is the shape a codebase running in several envs
    // wants, and `--universe-id` still wins per target the way
    // `resolve_universe` lets it win for `config`.
    let mut targets: Vec<(Option<String>, u64)> = match global.resolve_envs() {
        Ok(found) => found
            .into_iter()
            .map(|target| {
                (
                    Some(target.name),
                    global.universe_id.unwrap_or(target.universe_id),
                )
            })
            .collect(),
        Err(err) => return vec![live_row(Outcome::Error, one_line(&err))],
    };
    if targets.is_empty() {
        match global.universe_id {
            Some(universe_id) => targets.push((None, universe_id)),
            None => {
                return vec![live_row(
                    Outcome::Skipped,
                    "no target universe: pass --env <name>, --env all, or --universe-id <id>",
                )]
            }
        }
    }

    // Built up front so the key is read once, but not *demanded* until a target
    // has something to compare: the gate above is reached whether or not a key
    // was passed, and asking for one there would turn a run that had nothing to
    // do into an exit 1, which pushes a keyless pre-commit hook onto `--offline`
    // for a check that never runs.
    let client = global
        .api_key
        .clone()
        .map(|key| ConfigsClient::new(key, Repository::DataStoresConfig));

    let local = rtbf_fingerprints(declared);
    let mut reports = Vec::with_capacity(targets.len());
    for (env, universe_id) in targets {
        let env = env.as_deref();

        let Some(client) = client.as_ref() else {
            reports.push(at_env(
                live_row(
                    Outcome::Error,
                    "no API key: pass --api-key, set RBX_API_KEY, or run with --offline",
                ),
                env,
            ));
            continue;
        };

        let snapshot = match client.get_config(universe_id).await {
            Ok(snapshot) => snapshot,
            Err(err) => {
                reports.push(at_env(live_row(Outcome::Error, one_line(&err)), env));
                continue;
            }
        };

        let (published, unrecognised) = Templates::from_entries(&snapshot.entries);
        let live = rtbf_fingerprints(&published);

        let mut details: Vec<String> = local
            .iter()
            .filter(|line| !live.contains(line))
            .map(|line| format!("only local: {line}"))
            .chain(
                live.iter()
                    .filter(|line| !local.contains(line))
                    .map(|line| format!("only published: {line}")),
            )
            .collect();
        let differences = details.len();

        // Not drift, and not droppable either. `from_entries` skips a shape
        // this build does not know, so a universe configured by a newer release
        // must not fail CI here; staying silent about it would report a
        // published set smaller than the one Roblox holds.
        if unrecognised > 0 {
            details.push(format!(
                "{unrecognised} published entr{} left out: this build does not recognise the shape",
                if unrecognised == 1 { "y" } else { "ies" }
            ));
        }

        let report = if differences == 0 {
            live_row(Outcome::Clean, "local matches live")
        } else {
            live_row(
                Outcome::Drift,
                format!(
                    "{differences} template{} differ{}: run `rbx rtbf sync{}`",
                    if differences == 1 { "" } else { "s" },
                    if differences == 1 { "s" } else { "" },
                    match env {
                        Some(name) => format!(" --env {name}"),
                        None => format!(" --universe-id {universe_id}"),
                    }
                ),
            )
        };
        reports.push(at_env(report.details(details), env));
    }
    reports
}

/// A row labelled with its env, when there is one.
///
/// A bare `--universe-id` run has no env name to put here, because this file
/// has no env sections: a label invented for the column would read as a section
/// of `rbxrtbf.toml` that does not exist.
fn at_env(report: ToolReport, env: Option<&str>) -> ToolReport {
    match env {
        Some(name) => report.env(name),
        None => report,
    }
}

/// One stable line per template, sorted, so a reordered file is not drift.
///
/// Declared order carries no meaning (deletion is a match, not a sequence), and
/// the scope goes through `effective_scope` so an omitted `scope` and a
/// published `global` read as the same declaration rather than as a difference
/// nobody could act on.
fn rtbf_fingerprints(templates: &Templates) -> Vec<String> {
    let mut lines = Vec::with_capacity(templates.total());
    for key in &templates.keys {
        lines.push(format!(
            "key {}/{}/{}{}",
            key.store,
            key.effective_scope(),
            key.pattern,
            if key.ordered { " [ordered]" } else { "" }
        ));
    }
    for store in &templates.stores {
        lines.push(format!("store {}", store.pattern));
    }
    lines.sort();
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape `rbx meta`'s universe read fails with: Roblox's answer under
    /// a context naming the read. The row has to carry both.
    #[test]
    fn an_error_row_carries_the_cause_under_the_context() {
        let roblox = r#"API error 403 Forbidden: {"message":"Access denied"}"#;
        let err = anyhow::anyhow!(roblox).context("reading the universe");

        let row = one_line(&err);

        assert!(row.starts_with("reading the universe: "), "{row}");
        assert!(row.contains("403 Forbidden"), "{row}");
        assert!(row.contains("Access denied"), "{row}");
    }

    #[test]
    fn an_error_row_stays_on_one_line() {
        let err = anyhow::anyhow!("first line\nsecond line").context("outer");

        assert_eq!(one_line(&err), "outer: first line");
    }

    fn generated(dir: &Path, name: &str, on_disk: &str, rendered: &str) -> GeneratedFile {
        std::fs::write(dir.join(name), on_disk).expect("write");
        GeneratedFile::new(dir.join(name), rendered)
    }

    #[test]
    fn matching_generated_files_are_clean() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = generated(dir.path(), "a.luau", "return 1\n", "return 1\n");

        let (outcome, summary, details) = compare_generated(&[file], &[]);

        assert_eq!(outcome, Outcome::Clean);
        assert_eq!(summary, "1 generated file up to date");
        assert!(details.is_empty());
    }

    #[test]
    fn an_edited_generated_file_is_drift_and_names_the_line() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = generated(dir.path(), "a.luau", "return 2\n", "return 1\n");

        let (outcome, _, details) = compare_generated(&[file], &[]);

        assert_eq!(outcome, Outcome::Drift);
        assert!(details[0].contains("differs at line 1"), "{details:?}");
    }

    #[test]
    fn a_missing_generated_file_is_drift() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = GeneratedFile::new(dir.path().join("absent.luau"), "return 1\n");

        let (outcome, _, details) = compare_generated(&[file], &[]);

        assert_eq!(outcome, Outcome::Drift);
        assert!(details[0].contains("missing"), "{details:?}");
    }

    /// A formatter rewriting the generated path is drift that regenerating
    /// will not fix, so the detail says so instead of repeating the standard
    /// advice.
    #[test]
    fn a_whitespace_only_difference_says_regenerating_will_not_help() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = generated(dir.path(), "a.luau", "return   1\n", "return 1\n");

        let (outcome, _, details) = compare_generated(&[file], &[]);

        assert_eq!(outcome, Outcome::Drift);
        assert!(details[0].contains("whitespace only"), "{details:?}");
        assert!(details[0].contains("will not stop it"), "{details:?}");
    }

    /// A module left behind by a deleted env still looks generated and can
    /// still be required, so it is drift on its own.
    #[test]
    fn a_stale_file_is_drift_even_when_every_rendered_file_matches() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = generated(dir.path(), "a.luau", "return 1\n", "return 1\n");

        let (outcome, _, details) =
            compare_generated(&[file], &[dir.path().join("removed_env.luau")]);

        assert_eq!(outcome, Outcome::Drift);
        assert!(
            details[0].contains("not produced by the current inputs"),
            "{details:?}"
        );
    }

    #[test]
    fn a_summary_is_collapsed_to_its_first_line() {
        let err = anyhow::anyhow!("first line\n  second line\n  third");
        assert_eq!(one_line(&err), "first line");
    }

    #[test]
    fn the_standalone_block_is_labelled_default() {
        assert_eq!(env_label(None), "default");
        assert_eq!(env_label(Some("prod")), "prod");
    }

    // -----------------------------------------------------------------------
    // config/live, when the key is demanded
    // -----------------------------------------------------------------------

    /// A repo with an env-keyed config and no credential anywhere.
    fn keyless(dir: &Path) -> GlobalFlags {
        std::fs::write(dir.join("rbxconfig.toml"), "[dev]\n[dev.entries]\n").expect("write");
        GlobalFlags {
            api_key: None,
            cookie: None,
            no_auto_cookie: true,
            auto_cookie: false,
            env: None,
            place: None,
            places: dir.join("rbxplace.toml"),
            universe_id: None,
            place_id: Vec::new(),
        }
    }

    /// The check would have skipped whether or not a key was present, so
    /// asking for one turns a no-op into exit 1, and pushes a keyless
    /// pre-commit hook onto `--offline` for a check that never runs.
    #[tokio::test]
    async fn no_env_is_skipped_rather_than_failing_for_a_key_it_would_not_have_used() {
        let dir = tempfile::tempdir().expect("tempdir");
        let global = keyless(dir.path());

        let reports = config(&dir.path().join("rbxconfig.toml"), &[None], &global, false).await;

        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].outcome, Outcome::Skipped);
        assert!(reports[0].summary.contains("no --env"), "{reports:?}");
    }

    /// An env the config never declares is nothing to compare either, so the
    /// missing key is still not the thing to report.
    #[tokio::test]
    async fn an_env_with_no_section_is_skipped_rather_than_failing_for_a_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let global = keyless(dir.path());

        let reports = config(
            &dir.path().join("rbxconfig.toml"),
            &[Some("staging".to_string())],
            &global,
            false,
        )
        .await;

        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].outcome, Outcome::Skipped);
        assert!(
            reports[0].summary.contains("section in rbxconfig.toml"),
            "{reports:?}"
        );
    }

    /// The other half of the same rule: once there is something to compare,
    /// a missing key is a failure and not a quiet skip.
    #[tokio::test]
    async fn a_declared_env_with_no_key_is_still_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let global = keyless(dir.path());

        let reports = config(
            &dir.path().join("rbxconfig.toml"),
            &[Some("dev".to_string())],
            &global,
            false,
        )
        .await;

        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].outcome, Outcome::Error);
        assert!(reports[0].summary.contains("no API key"), "{reports:?}");
        assert_eq!(reports[0].env.as_deref(), Some("dev"));
    }

    // -----------------------------------------------------------------------
    // rtbf: the local row, and when the live row demands a key
    // -----------------------------------------------------------------------

    /// A `rbxrtbf.toml` at `path`, with no `rbxplace.toml` beside it: the
    /// directory `rbx check` finds when rtbf is the only tool configured.
    fn rtbf_file(dir: &Path, body: &str) -> std::path::PathBuf {
        let path = dir.join("rbxrtbf.toml");
        std::fs::write(&path, body).expect("write");
        path
    }

    fn rtbf_global(dir: &Path) -> GlobalFlags {
        GlobalFlags {
            api_key: None,
            cookie: None,
            no_auto_cookie: true,
            auto_cookie: false,
            env: None,
            place: None,
            places: dir.join("rbxplace.toml"),
            universe_id: None,
            place_id: Vec::new(),
        }
    }

    const ONE_TEMPLATE: &str = "[[key]]\nstore = \"Inventory\"\npattern = \"User_{UserId}\"\n";

    /// The two rows, and only those two: a repo holding this file alone gets a
    /// verdict on it and nothing else.
    #[tokio::test]
    async fn a_valid_file_is_clean_locally_and_names_its_count() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = rtbf_file(dir.path(), ONE_TEMPLATE);

        let reports = rtbf(&path, &rtbf_global(dir.path()), false).await;

        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].check, "templates");
        assert_eq!(reports[0].outcome, Outcome::Clean);
        assert!(reports[0].summary.contains("1 template"), "{reports:?}");
        assert_eq!(reports[1].check, "live");
    }

    /// The whole reason the local row exists. A miscased token is stored
    /// happily by Roblox and matches nothing, so the only place it can be
    /// caught is here, from the file alone.
    #[tokio::test]
    async fn a_miscased_token_is_an_error_on_the_local_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = rtbf_file(
            dir.path(),
            "[[key]]\nstore = \"Inventory\"\npattern = \"User_{userId}\"\n",
        );

        let reports = rtbf(&path, &rtbf_global(dir.path()), true).await;

        assert_eq!(reports[0].check, "templates");
        assert_eq!(reports[0].outcome, Outcome::Error);
    }

    /// An empty declaration is a legitimate state: a universe that stores no
    /// user data has nothing to declare, and reporting drift on it would leave
    /// a repo no way to say so.
    #[tokio::test]
    async fn a_file_declaring_nothing_is_clean_and_says_so() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = rtbf_file(dir.path(), "");

        let reports = rtbf(&path, &rtbf_global(dir.path()), true).await;

        assert_eq!(reports[0].outcome, Outcome::Clean);
        assert!(reports[0].summary.contains("no templates"), "{reports:?}");
    }

    /// Every rule the local row checks is local, so `--offline` must not take
    /// it away: that is the difference between a keyless pre-commit hook that
    /// catches a dead template and one that checks nothing.
    #[tokio::test]
    async fn offline_keeps_the_local_row_and_skips_only_the_live_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = rtbf_file(dir.path(), ONE_TEMPLATE);

        let reports = rtbf(&path, &rtbf_global(dir.path()), true).await;

        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].outcome, Outcome::Clean);
        assert_eq!(reports[1].outcome, Outcome::Skipped);
        assert!(reports[1].summary.contains("--offline"), "{reports:?}");
    }

    /// The same rule `config` follows: with no target there is nothing to
    /// compare, so a missing key must not turn a run that would have skipped
    /// into an exit 1.
    #[tokio::test]
    async fn no_target_is_skipped_rather_than_failing_for_a_key_it_would_not_have_used() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = rtbf_file(dir.path(), ONE_TEMPLATE);

        let reports = rtbf(&path, &rtbf_global(dir.path()), false).await;

        assert_eq!(reports[1].check, "live");
        assert_eq!(reports[1].outcome, Outcome::Skipped);
        assert!(
            reports[1].summary.contains("no target universe"),
            "{reports:?}"
        );
    }

    /// The other half of that rule: once a universe is named, there really is
    /// something to compare, and a missing key is a failure rather than a
    /// quiet skip.
    #[tokio::test]
    async fn a_named_universe_with_no_key_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = rtbf_file(dir.path(), ONE_TEMPLATE);
        let global = GlobalFlags {
            universe_id: Some(109876543210987),
            ..rtbf_global(dir.path())
        };

        let reports = rtbf(&path, &global, false).await;

        assert_eq!(reports[1].outcome, Outcome::Error);
        assert!(reports[1].summary.contains("no API key"), "{reports:?}");
        // No env section exists in this file, so no label is invented for one.
        assert_eq!(reports[1].env, None);
    }

    /// A file that does not parse is one failure, not two: the local row owns
    /// the message and the live row points at it.
    #[tokio::test]
    async fn an_unparseable_file_fails_once_and_defers_the_live_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = rtbf_file(dir.path(), "[[key]]\nstore =\n");

        let reports = rtbf(&path, &rtbf_global(dir.path()), false).await;

        assert_eq!(reports[0].outcome, Outcome::Error);
        assert_eq!(reports[1].outcome, Outcome::Skipped);
        assert!(reports[1].summary.contains("rtbf/templates"), "{reports:?}");
    }

    /// A key template, built rather than parsed: these two tests are about the
    /// comparison rule, not about the file format, and `rbx-rtbf` already owns
    /// tests for the parse.
    fn key(store: &str, scope: Option<&str>) -> rbx_rtbf::model::KeyTemplate {
        rbx_rtbf::model::KeyTemplate {
            store: store.to_string(),
            pattern: "U_{UserId}".to_string(),
            scope: scope.map(str::to_string),
            ordered: false,
        }
    }

    /// Declared order carries no meaning, so a reordered file must not read as
    /// drift. Asserted on the fingerprints rather than through a mock server,
    /// because the ordering rule *is* the comparison.
    #[test]
    fn a_reordered_file_fingerprints_the_same() {
        let one = Templates {
            keys: vec![key("A", None), key("B", None)],
            stores: Vec::new(),
        };
        let other = Templates {
            keys: vec![key("B", None), key("A", None)],
            stores: Vec::new(),
        };

        assert_eq!(rtbf_fingerprints(&one), rtbf_fingerprints(&other));
    }

    /// An omitted `scope` and a published `global` are the same declaration:
    /// Roblox's own default, and `from_entries` drops it on the way in.
    /// Fingerprinting them apart would report drift nobody could ever clear.
    #[test]
    fn an_omitted_scope_and_an_explicit_global_fingerprint_the_same() {
        let omitted = Templates {
            keys: vec![key("A", None)],
            stores: Vec::new(),
        };
        let explicit = Templates {
            keys: vec![key("A", Some("global"))],
            stores: Vec::new(),
        };

        assert_eq!(rtbf_fingerprints(&omitted), rtbf_fingerprints(&explicit));
    }

    // ── env/root ──

    async fn develop_with_root(
        root_place_id: u64,
    ) -> (wiremock::MockServer, rbx_core::api::ApiBase) {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/universes/100"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "rootPlaceId": root_place_id })),
            )
            .mount(&server)
            .await;
        let base = rbx_core::api::ApiBase::new(server.uri());
        (server, base)
    }

    fn places_file(content: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("rbxplace.toml");
        std::fs::write(&path, content).expect("write");
        (dir, path)
    }

    fn dev() -> Vec<Option<String>> {
        vec![Some("dev".to_string())]
    }

    #[tokio::test]
    async fn a_start_place_that_matches_roblox_is_clean() {
        let (_server, base) = develop_with_root(1001).await;
        let (_d, path) = places_file("[dev]\nuniverse_id = 100\nplaces.main = 1001\n");

        let reports = env_root(&path, &dev(), false, &base).await;
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].outcome, Outcome::Clean, "{reports:?}");
        assert_eq!(reports[0].check, "root");
    }

    /// `main` is only the convention. When Roblox's start place is on file
    /// under another key, the row says which `root` fixes it.
    #[tokio::test]
    async fn a_start_place_on_file_under_another_key_is_drift_naming_the_fix() {
        let (_server, base) = develop_with_root(1002).await;
        let (_d, path) =
            places_file("[dev]\nuniverse_id = 100\nplaces.main = 1001\nplaces.lobby = 1002\n");

        let reports = env_root(&path, &dev(), false, &base).await;
        assert_eq!(reports[0].outcome, Outcome::Drift, "{reports:?}");
        assert!(
            reports[0].details[0].contains("root = \"lobby\""),
            "{reports:?}"
        );
    }

    #[tokio::test]
    async fn no_env_means_no_row_and_offline_skips_without_asking_roblox() {
        let (server, base) = develop_with_root(1001).await;
        let (_d, path) = places_file("[dev]\nuniverse_id = 100\nplaces.main = 1001\n");

        assert!(env_root(&path, &[None], false, &base).await.is_empty());

        let offline = env_root(&path, &dev(), true, &base).await;
        assert_eq!(offline[0].outcome, Outcome::Skipped);
        assert!(server.received_requests().await.unwrap().is_empty());
    }
}
