use anyhow::{bail, Context, Result};
use colored::Colorize;

use crate::api::activation::{audience_names, audience_to_write};
use crate::api::RbxClient;
use crate::commands::pull::{read_remote, RemoteRead};
use crate::config::{Access, Config, Game, IconSetting, MediaConfig, MediaSet};
use crate::ctx::MetaCtx;
use crate::diff::{build_plan, desired_order, refresh_icon, IconPlan, SyncPlan};
use crate::lockfile::{
    GameLock, Lockfile, MediaLock, MediaLockfile, DEFAULT_ENV, LOCKFILE_NAME, LOCKFILE_VERSION,
};
use crate::refresh::{refresh, Refreshed};
use rbx_core::confirm::confirm_destructive;
use rbx_core::newer::{self, Newer};
use rbx_core::places::PlacesFile;

/// What the command line asked of one run.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    pub dry_run: bool,
    pub yes: bool,
    /// Write over what was changed on Roblox since the last sync or pull.
    pub overwrite_newer: bool,
}

pub async fn run(ctx: &MetaCtx<'_>, options: Options) -> Result<()> {
    let roblox = Live {
        api_key: ctx.api_key(),
    };
    run_with(ctx, options, &|| ctx.resolve_cookie(), &roblox).await
}

/// Where the planning pass reads Roblox from.
///
/// A seam for the tests, which have no Roblox to read: `Live` is the only
/// implementation a build ships.
trait Roblox {
    async fn read(
        &self,
        universe_id: u64,
        place_id: u64,
        media: &MediaConfig,
        cookie: Option<&str>,
    ) -> Result<RemoteRead>;

    /// The image the place holds as its icon, `None` for no icon. Read only
    /// for the experience's own media with an icon declared.
    async fn place_icon(&self, universe_id: u64, place_id: u64) -> Result<Option<u64>>;
}

struct Live {
    api_key: Option<String>,
}

impl Roblox for Live {
    async fn read(
        &self,
        universe_id: u64,
        place_id: u64,
        media: &MediaConfig,
        cookie: Option<&str>,
    ) -> Result<RemoteRead> {
        let client = RbxClient::new(
            self.api_key.clone(),
            cookie.map(String::from),
            universe_id,
            place_id,
            media.bleed,
            media.language_code.clone(),
        );
        read_remote(&client).await
    }

    async fn place_icon(&self, universe_id: u64, place_id: u64) -> Result<Option<u64>> {
        RbxClient::new(
            self.api_key.clone(),
            None,
            universe_id,
            place_id,
            true,
            None,
        )
        .get_place_icon()
        .await
    }
}

/// `resolve_cookie` is asked only when the cookie has something to do, so a
/// run that neither reads nor writes with it never raises the question of the
/// Studio session. Asking twice costs nothing: the answer is cached for the
/// process.
async fn run_with(
    ctx: &MetaCtx<'_>,
    options: Options,
    resolve_cookie: &dyn Fn() -> Option<String>,
    roblox: &impl Roblox,
) -> Result<()> {
    let Options {
        dry_run,
        yes,
        overwrite_newer,
    } = options;
    let config = Config::load(&ctx.config)?;
    let config_dir = ctx
        .config
        .parent()
        .unwrap_or(std::path::Path::new("."))
        .to_path_buf();
    let lockfile_path = config_dir.join(LOCKFILE_NAME);
    let mut lockfile = Lockfile::load(&lockfile_path)?;

    let targets = ctx.resolve_targets(&config)?;
    // The header appears only when there is more than one env to separate, so
    // a single-env run prints exactly what it always has.
    let many = targets.len() > 1;

    // The first of the two moments the cookie has something to do: a field
    // only it can read back is declared, so the reads below want it. The
    // second is a plan that writes with it, further down.
    let reads_cookie_fields = targets
        .iter()
        .any(|(env, _, _)| manages_cookie_fields(&config.resolve_env(Some(env)).0));
    let mut cookie = if reads_cookie_fields {
        resolve_cookie()
    } else {
        None
    };

    // Planning pass. It reads Roblox and writes nothing there, which is what
    // lets one confirmation cover the whole run, below.
    let mut planned: Vec<PlannedEnv> = Vec::new();
    let mut cookie_fields_unread = false;
    for (env, universe_id, place_id) in &targets {
        if many {
            println!("\n{} {}", "env:".bold(), env.bold());
        }

        let (game, media) = config.resolve_env(Some(env));
        Config::validate_invariants(&game)?;
        config.validate_audience(Some(env.as_str()))?;
        Config::validate_media_paths(&media, &config_dir)?;

        let env_lock = lockfile.env_view(env);

        // Safety: refuse to re-point this section silently, at either level.
        // `sync` diffs against it to decide what to send, so nothing about the
        // section may describe a different target. See `commands::ensure_not_repointed`.
        super::ensure_not_repointed(
            env,
            &env_lock,
            *universe_id,
            *place_id,
            super::Repoint::Nothing,
        )?;

        // Roblox's side, read before anything is planned. The plan below is
        // the config against what Roblox holds now, so a value changed on the
        // Creator Hub is in it. Planned against the lockfile alone, that value
        // was invisible: the two local files agreed and the run said in sync.
        let remote = roblox
            .read(*universe_id, *place_id, &media, cookie.as_deref())
            .await?;
        let Refreshed { lock: seen, newer } = refresh(&game, &env_lock.game, &remote);
        cookie_fields_unread |= cookie.is_none() && manages_cookie_fields(&game);

        // The media set this env writes, and whether the lockfile's ids belong
        // to it. Ids recorded for another set, or by a version that did not
        // say which, are planned around rather than acted on: deleting or
        // reordering them through this set's routes would hit nothing, or the
        // wrong image.
        let target = media.target();
        let has_media = media.icon.is_some() || !media.thumbnails.is_empty();
        let mut lock_media = env_lock.media.clone();
        if has_media && !lock_media.belongs_to(&target) {
            report_foreign_media(&lock_media, &target);
            lock_media = lock_media.without_language_set();
        }

        // The two public reads this planning pass makes, and the only ones:
        // they have to land before anything is written, and belong in a dry
        // run too. Neither sends a credential.
        if has_media {
            check_media_target(*universe_id, *place_id, &media, &lock_media).await?;
        }

        let mut plan = build_plan(&game, &media, &seen, &lock_media, &config_dir)?;
        let mut newer = newer;

        // Own media goes on the start place. Refused here, before anything is
        // written, when the env's place is another one: the universe read
        // above names it. Whenever media is declared, and not only when there
        // is something to write: a start place moved on the Creator Hub left
        // the plan empty, and the run said in sync while the experience page
        // showed none of it.
        if target == MediaSet::Own && has_media {
            check_start_place(&remote.universe, *universe_id, *place_id)?;
        }

        // The own icon, against what the start place holds now. Read through
        // the key, which own media needs with `asset:read` anyway.
        let mut drop_recorded_icon = false;
        if target == MediaSet::Own && media.icon.is_some() {
            let live = roblox
                .place_icon(*universe_id, *place_id)
                .await
                .context("reading the icon Roblox holds, to plan against it")?;
            let icon = std::mem::take(&mut plan.icon);
            let refreshed = refresh_icon(icon, &media, &lock_media, live);
            plan.icon = refreshed.plan;
            newer.extend(refreshed.newer);
            // `icon = false` already holds on Roblox: a recorded image no
            // longer describes anything there.
            drop_recorded_icon = matches!(media.icon, Some(IconSetting::Removed))
                && live.is_none()
                && lock_media.icon.is_some();
        }
        if drop_recorded_icon && !dry_run {
            lockfile.env_mut(env).media.icon = None;
            lockfile.save(&lockfile_path)?;
        }
        plan.visibility_audience = plan
            .visibility_change
            .as_ref()
            .zip(remote.audiences.as_deref())
            .filter(|(target, audiences)| audience_to_write(target, audiences).is_some())
            .map(|(_, audiences)| audiences.to_vec());

        // Whether a cookie will be there for an audience the key cannot
        // write, asked now so the plan can say which of the two happens.
        if plan.visibility_audience.is_some() && cookie.is_none() {
            cookie = resolve_cookie();
        }
        print_plan(&plan, env, cookie.is_some());

        // Uploads kept for a retry whose image the config no longer declares
        // will never be attached: dropped, like the stale entries below.
        if target == MediaSet::Own {
            let declared = declared_hashes(&plan, &lock_media);
            let stale = lockfile
                .env_view(env)
                .media
                .uploaded
                .iter()
                .filter(|m| !declared.contains(m.hash.as_str()))
                .count();
            if stale > 0 && !dry_run {
                lockfile
                    .env_mut(env)
                    .media
                    .uploaded
                    .retain(|m| declared.contains(m.hash.as_str()));
                lockfile.save(&lockfile_path)?;
            }
        }

        // Lockfile bookkeeping, before the "nothing to do" exit and outside the
        // confirmation gate below.
        //
        // A thumbnail entry with no `image_id` produces no remote work (nothing
        // to delete, nothing to reorder) so it never appears in a plan, and a
        // lockfile holding only these yields an empty plan. Pruned after that
        // exit, it would never be pruned at all, which is how these came to
        // survive every sync forever. It is a local write and touches nothing
        // on Roblox, so it does not belong behind a prompt about applying
        // remote changes either.
        let stale_thumbnails = imageless_thumbnails(&lockfile.env_view(env).media.thumbnails);
        if stale_thumbnails > 0 {
            println!(
                "\n{} {} stale thumbnail lock entr{} with no image_id",
                if dry_run { "Would drop" } else { "Dropping" }
                    .cyan()
                    .bold(),
                stale_thumbnails,
                if stale_thumbnails == 1 { "y" } else { "ies" }
            );
            if !dry_run {
                prune_imageless_thumbnails(&mut lockfile.env_mut(env).media.thumbnails);
                lockfile.save(&lockfile_path)?;
            }
        }

        if plan.is_empty() && stale_thumbnails == 0 {
            println!("{}", "Nothing to do, everything is in sync.".green());
        }

        planned.push(PlannedEnv {
            env: env.clone(),
            universe_id: *universe_id,
            place_id: *place_id,
            game,
            media,
            plan,
            seen,
            newer,
        });
    }

    if cookie_fields_unread {
        eprintln!(
            "note: no cookie, so the cookie-only fields were compared with the lockfile and not \
             with Roblox."
        );
    }

    // After the plans, so whoever is refused has already seen what would have
    // gone. Before the dry run returns, so a preview cannot report a plan the
    // real run refuses.
    report_newer(ctx, &planned, overwrite_newer)?;

    let pending: Vec<&PlannedEnv> = planned.iter().filter(|p| !p.plan.is_empty()).collect();

    if dry_run {
        if !pending.is_empty() {
            println!("\n{}", "(dry-run: no changes applied)".dimmed());
        }
        return Ok(());
    }

    if pending.is_empty() {
        if record_seen(&mut lockfile, &planned) {
            lockfile.save(&lockfile_path)?;
            println!(
                "{}",
                format!("{LOCKFILE_NAME} now records what Roblox has.").dimmed()
            );
        }
        return Ok(());
    }

    // Both credential checks happen before the prompt, and before anything is
    // sent. A cookie problem is the user's to fix either way, and finding out
    // after typing "yes" (or worse, after half the plan has landed) is the
    // failure this ordering exists to prevent.
    let uses_cookie = pending.iter().any(|p| p.plan.uses_cookie());
    if uses_cookie && cookie.is_none() {
        cookie = resolve_cookie();
    }
    let writes_with_cookie = pending.iter().any(|p| p.plan.needs_cookie());
    if writes_with_cookie && cookie.is_none() && ctx.cookie_refused() {
        bail!(rbx_core::session::EMPTY_COOKIE);
    }
    if writes_with_cookie && cookie.is_none() {
        bail!(
            "Cannot apply legacy / cookie-only fields (server_fill / allow_copying / \
             visibility = \"limited\" / \
             studio_access_to_apis_allowed / mesh_and_image_apis_allowed / beta_mode / \
             genre / avatar / \
             engine_avatar_settings / paid_access / permissions) without a cookie. \
             Pass --cookie, set RBX_COOKIE, or sign in to Roblox Studio."
        );
    }
    // Going public on an audience without Everyone: with no cookie to write
    // it, refused here, before the prompt and before any call. Private goes
    // ahead: switching off is the safe half, and the switch names what is left.
    if cookie.is_none() {
        for p in &pending {
            if let (Some(Access::Public), Some(audiences)) =
                (&p.plan.visibility_change, &p.plan.visibility_audience)
            {
                if ctx.cookie_refused() {
                    bail!(
                        "env {}: going public needs the audience changed, and it is {}: no \
                         Everyone. The API key cannot change an audience, so nothing was \
                         sent.\n  {}",
                        p.env,
                        audience_names(audiences),
                        rbx_core::session::EMPTY_COOKIE
                    );
                }
                bail!(
                    "env {}: going public needs the audience changed, and it is {}: no \
                     Everyone. The API key cannot change an audience, and there is no cookie, so \
                     nothing was sent.\n  \
                     Pass --cookie, set RBX_COOKIE or sign in to Roblox Studio, and `rbx` writes \
                     it before switching with the key. Or set Audience to Everyone once in the \
                     Creator Hub; after that the key alone is enough.",
                    p.env,
                    audience_names(audiences)
                );
            }
        }
    }

    let clients: Vec<RbxClient> = pending
        .iter()
        .map(|p| {
            RbxClient::new(
                ctx.api_key(),
                cookie.clone(),
                p.universe_id,
                p.place_id,
                p.media.bleed,
                p.media.language_code.clone(),
            )
        })
        .collect();

    // Asked here so a dead session is a refusal the user meets before the
    // prompt rather than after it. `apply_plan` asks again, and gets the same
    // answer for free: the verdict is cached for the process, so this is one
    // round trip however many envs the run covers.
    for (p, client) in pending.iter().zip(&clients) {
        if p.plan.needs_cookie() || (client.has_cookie() && p.plan.uses_cookie()) {
            client.require_valid_session().await?;
        }
    }

    // The cookie-only half of a plan is written as whichever account the
    // cookie signs in as, and an env name does not say which one that is. The
    // check above has already identified it when the plan needs a cookie, so
    // naming it here costs nothing; a key-only plan names no account, because
    // none was established. One cookie serves the whole run, so the account
    // the first client knows is the account every env is written as.
    let account = clients[0].known_account().await;
    let envs: Vec<&str> = pending.iter().map(|p| p.env.as_str()).collect();
    // A bare `--universe-id` names no env, so no `confirm` can be read for
    // it: such a write is always asked about, or needs `--yes`.
    confirm_destructive(
        &rbx_core::session::as_account(account.as_ref(), &apply_prompt(&envs)),
        ctx.global.universe_id.is_some()
            || (ctx.env().is_some() && any_env_requires_confirm(ctx.places_path(), &envs)),
        yes,
    )?;

    // What the reads found, recorded before the first write: each step below
    // then moves the lockfile from what Roblox had to what it was sent, and a
    // run that stops halfway leaves it describing Roblox as it is.
    if record_seen(&mut lockfile, &planned) {
        lockfile.save(&lockfile_path)?;
    }

    for (p, client) in pending.iter().zip(&clients) {
        if many {
            println!("\n{} {}", "env:".bold(), p.env.bold());
        }
        apply_plan(
            client,
            &p.plan,
            &p.game,
            ApplyTarget {
                env: &p.env,
                universe_id: p.universe_id,
                place_id: p.place_id,
            },
            &mut lockfile,
            &lockfile_path,
        )
        .await?;
    }

    Ok(())
}

/// One env as the planning pass left it, carried to the apply pass.
///
/// The two passes are why this type exists. A confirmation asked inside a
/// single loop is reached after earlier envs have already been written, which
/// is no longer a question the user can answer no to; planning every env first
/// writes nothing to Roblox and leaves one prompt covering the run.
///
/// Every env is kept, not only the ones with work: an env whose plan is empty
/// can still have been read holding something the lockfile does not record.
struct PlannedEnv {
    env: String,
    universe_id: u64,
    place_id: u64,
    game: Game,
    media: MediaConfig,
    plan: SyncPlan,
    /// The lock section as Roblox was read to stand, which is what `plan` was
    /// built against. See [`crate::refresh`].
    seen: GameLock,
    /// Fields changed on Roblox since the lockfile recorded them, that `plan`
    /// would write over.
    newer: Vec<String>,
}

/// Whether the config sets a field only the session cookie can read back.
///
/// Without a cookie those are planned against the lockfile, the one case left
/// where a change made on Roblox goes unseen, so the run says so.
fn manages_cookie_fields(game: &Game) -> bool {
    game.allow_copying.is_some()
        || game.server_fill.is_some()
        || game.studio_access_to_apis_allowed.is_some()
        || game.mesh_and_image_apis_allowed.is_some()
        || game.beta_mode.is_some()
        || game.genre.is_some()
        || game.paid_access.is_some()
        || game.avatar.kind.is_some()
        || game.avatar.animation.is_some()
        || game.avatar.collision.is_some()
        || game.avatar.joint_positioning.is_some()
}

/// Record what the reads found, for every env planned. Returns whether the
/// lockfile changed.
///
/// Local bookkeeping, like pruning the stale thumbnail entries: it states what
/// Roblox was just read to hold and sends nothing. It is what lets `check`
/// agree with a `sync` that found Roblox already holding what the config asks
/// for, where nothing was written and so nothing else would record it.
fn record_seen(lockfile: &mut Lockfile, planned: &[PlannedEnv]) -> bool {
    let mut changed = false;
    for p in planned {
        if lockfile.env_view(&p.env).game == p.seen {
            continue;
        }
        lockfile.version = LOCKFILE_VERSION;
        let el = lockfile.env_mut(&p.env);
        el.universe_id = p.universe_id;
        el.place_id = p.place_id;
        el.game = p.seen.clone();
        changed = true;
    }
    changed
}

/// Stop a run that would write over what was changed on Roblox, or say what it
/// replaces when that was asked for. See [`rbx_core::newer`].
fn report_newer(ctx: &MetaCtx<'_>, planned: &[PlannedEnv], overwrite_newer: bool) -> Result<()> {
    let changed: Vec<Newer<'_>> = planned
        .iter()
        .filter(|p| !p.newer.is_empty())
        .map(|p| Newer {
            env: &p.env,
            values: &p.newer,
        })
        .collect();
    let envs: Vec<&str> = changed.iter().map(|newer| newer.env).collect();
    // A target named by id on the command line has no env to name in the
    // hint, so the hint carries the ids.
    let by_id = ctx
        .global
        .universe_id
        .and(planned.first())
        .map(|p| format!("--universe-id {} --place-id {}", p.universe_id, p.place_id));

    // Plain `pull` leaves the media alone: an icon is brought in by
    // `--accept-remote`, which downloads it.
    let pull = if changed
        .iter()
        .any(|newer| newer.values.iter().any(|v| v.starts_with("icon:")))
    {
        "rbx meta pull --accept-remote"
    } else {
        "rbx meta pull"
    };
    newer::report(
        &changed,
        overwrite_newer,
        &ctx.config,
        &newer::pull_hint_for(pull, &envs, DEFAULT_ENV, by_id.as_deref()),
    )
}

/// The question a sync asks once, covering every env it is about to write.
///
/// One env renders as it always did (`[dev]`), and several are listed in the
/// same slot: what is being asked is a single question about the whole run, so
/// it names the whole run.
fn apply_prompt(envs: &[&str]) -> String {
    format!("Apply planned changes to [{}]?", envs.join(", "))
}

/// Whether any env this run writes to carries `confirm = true` in
/// rbxplace.toml.
///
/// Any, not all: the gate exists for the env that asked for it, and a run that
/// also touches an env that did not is still touching that one. A file that
/// will not load gates nothing, which is also the standalone case: with no
/// `--env` the target came from `[experience]` in rbxmeta.toml and there is no
/// env to gate against.
fn any_env_requires_confirm(places_path: &std::path::Path, envs: &[&str]) -> bool {
    PlacesFile::load(places_path)
        .ok()
        .map(|pf| {
            envs.iter()
                .any(|env| pf.get(env).map(|e| e.confirm()).unwrap_or(false))
        })
        .unwrap_or(false)
}

/// Which env the applied changes are recorded against.
///
/// A struct rather than three more parameters: `apply_plan` already takes a
/// client, a plan, a config and two pieces of lockfile, and three bare values
/// of which two are `u64` is the shape where a call site silently swaps two
/// arguments.
struct ApplyTarget<'a> {
    env: &'a str,
    universe_id: u64,
    place_id: u64,
}

/// Send the plan to Roblox, persisting each step to the lockfile as it lands.
///
/// Split out of `run` so it can be driven against a mock server: `run` resolves
/// config, builds the plan and prompts, none of which a test of the call
/// *ordering* wants to reproduce. The ordering is the reason this exists:
/// going public must activate before every other call and going private must
/// deactivate after them all, because Roblox rejects
/// `privateServerPriceRobux > 0` on a private universe. That rule lives here
/// and nowhere else, so it was untestable while this was inlined in `run`.
///
/// Each call is followed by its own `lockfile.save`, so a crash mid-sequence
/// leaves the lockfile agreeing with what Roblox actually has.
///
/// #63: the session check is the first statement, before the lockfile is even
/// touched. It is asked in `run` too, early enough to precede the prompt, but
/// the guarantee that no half of a sync can land on a dead cookie has to hold
/// here, where the writes are: a check that lives only at the caller is one
/// refactor away from being skipped. The verdict is cached per process, so
/// asking twice costs one round trip.
async fn apply_plan(
    client: &RbxClient,
    plan: &SyncPlan,
    game: &Game,
    target: ApplyTarget<'_>,
    lockfile: &mut Lockfile,
    lockfile_path: &std::path::Path,
) -> Result<()> {
    let ApplyTarget {
        env,
        universe_id,
        place_id,
    } = target;

    if plan.needs_cookie() || (client.has_cookie() && plan.uses_cookie()) {
        client.require_valid_session().await?;
    }

    lockfile.version = LOCKFILE_VERSION;
    {
        let el = lockfile.env_mut(env);
        el.universe_id = universe_id;
        el.place_id = place_id;
    }

    // Toward an active setting (public, or limited to friends): first. Other
    // PATCHes (notably privateServerPriceRobux > 0) require an active
    // universe, so it has to be flipped before they are sent.
    if let Some(access) = plan.visibility_change.as_ref().filter(|a| a.is_active()) {
        println!(
            "\n{} visibility → {} (first, unlocks other patches)...",
            "Setting".cyan().bold(),
            access
        );
        client.set_universe_access(access).await?;
        lockfile.env_mut(env).game.set_access(access.clone());
        lockfile.save(lockfile_path)?;
        println!("  {} visibility set to {}", "✓".green(), access);
    }

    // Apply universe patch.
    if let Some(patch) = &plan.universe_patch {
        println!("\n{} universe...", "Patching".cyan().bold());
        client
            .patch_universe(patch.body.clone(), &patch.mask)
            .await?;
        // Only the fields this call actually wrote.
        //
        // This used to assign `config_to_lock(game)` wholesale, which recorded
        // the cookie-only fields as applied too, before the legacy patch that
        // applies them had run, and regardless of whether it then failed. The
        // two blocks below already do it the narrow way; this one did not, and
        // the mismatch stopped being cosmetic when `permissions` and the
        // avatar scale tables arrived: those are write-only, so the lockfile is
        // the *only* record of them and no `pull` can ever correct it.
        let el = lockfile.env_mut(env);
        el.game.voice_chat = game.voice_chat;
        el.game.private_server = game.private_server.clone();
        el.game.devices = game.devices.clone();
        el.game.social_links = game.social_links.clone();
        lockfile.save(lockfile_path)?;
        println!("  {} universe patched", "✓".green());
    }

    // Apply place patch.
    if let Some(patch) = &plan.place_patch {
        println!("\n{} place...", "Patching".cyan().bold());
        client.patch_place(patch.body.clone(), &patch.mask).await?;
        let el = lockfile.env_mut(env);
        el.game.name = game.name.clone();
        el.game.description = game.description.clone();
        el.game.server_size = game.server_size;
        lockfile.save(lockfile_path)?;
        println!("  {} place patched", "✓".green());
    }

    // Apply legacy place patch (cookie-only fields).
    if let Some(patch) = &plan.place_legacy_patch {
        println!("\n{} place (legacy, cookie)...", "Patching".cyan().bold());
        client.patch_place_legacy(patch.body.clone()).await?;
        let el = lockfile.env_mut(env);
        el.game.server_fill = game.server_fill.clone();
        el.game.allow_copying = game.allow_copying;
        lockfile.save(lockfile_path)?;
        println!("  {} legacy place patched", "✓".green());
    }

    // Apply legacy universe-config patch (cookie-only fields).
    if let Some(patch) = &plan.universe_legacy_patch {
        println!(
            "\n{} universe config (legacy, cookie)...",
            "Patching".cyan().bold()
        );
        let response = client
            .patch_universe_config_legacy(patch.body.clone())
            .await?;
        report_engine_echo(patch, &response);
        let el = lockfile.env_mut(env);
        el.game.studio_access_to_apis_allowed = game.studio_access_to_apis_allowed;
        el.game.mesh_and_image_apis_allowed = game.mesh_and_image_apis_allowed;
        el.game.permissions = game.permissions;
        el.game.avatar = game.avatar;
        el.game.paid_access = game.paid_access.clone();
        el.game.genre = game.genre;
        // From the patch, not recomputed: the hash has to describe the exact
        // document that just went over the wire. `None` here means this patch
        // carried no engine settings, so whatever the lock held still stands.
        if let Some(hash) = &patch.engine_avatar_settings_hash {
            el.game.engine_avatar_settings_hash = Some(hash.clone());
        }
        lockfile.save(lockfile_path)?;
        println!("  {} legacy universe config patched", "✓".green());
    }

    // Beta mode (Experience Releases, cookie-only).
    if let Some(enabled) = plan.beta_mode_change {
        println!("\n{} beta_mode → {}...", "Setting".cyan().bold(), enabled);
        client.set_beta_mode(enabled).await?;
        lockfile.env_mut(env).game.beta_mode = Some(enabled);
        lockfile.save(lockfile_path)?;
        println!("  {} beta_mode set to {}", "✓".green(), enabled);
    }

    // Toward an inactive setting (private, or limited to playtesters): last.
    // Keeps the universe in its more permissive state until all other patches
    // have been applied.
    if let Some(access) = plan.visibility_change.as_ref().filter(|a| !a.is_active()) {
        println!(
            "\n{} visibility → {} (last)...",
            "Setting".cyan().bold(),
            access
        );
        client.set_universe_access(access).await?;
        lockfile.env_mut(env).game.set_access(access.clone());
        lockfile.save(lockfile_path)?;
        println!("  {} visibility set to {}", "✓".green(), access);
    }

    // Before the first media write, the lockfile's media section is claimed
    // for the set being written. A section recorded for another set was
    // planned around (see `report_foreign_media`), so its entries are dropped
    // here rather than left to be read as this set's.
    if plan.has_media_work() {
        let target = client.media_target();
        let section = &mut lockfile.env_mut(env).media;
        if !section.belongs_to(&target) {
            *section = section.without_language_set();
        }
        section.written_for = Some(target.lock_key());
        lockfile.save(lockfile_path)?;
    }

    // The experience's own media: the owner the images belong to, read once,
    // after checking the env's place is the start place. Before any upload.
    let own = client.media_target() == MediaSet::Own;
    // Only an upload needs it: a restore or a removal names no new image.
    let uploads = matches!(plan.icon, IconPlan::Upload { .. }) || !plan.thumbnails.is_empty();
    let owner = if own && uploads {
        Some(client.own_media_owner().await?)
    } else {
        None
    };

    // The own icon: upload (or reuse an earlier upload), record it, then set.
    if let (IconPlan::Upload { bytes, hash, path }, Some(owner)) = (&plan.icon, &owner) {
        println!("\n{} icon: {}", "Uploading".cyan().bold(), path.display());
        let image_id = upload_once(
            client,
            owner,
            Upload {
                bytes,
                hash,
                name: "Experience icon",
            },
            lockfile,
            lockfile_path,
            env,
        )
        .await?;
        client.set_place_icon(image_id).await?;
        let media = &mut lockfile.env_mut(env).media;
        media.icon = Some(MediaLock {
            hash: hash.clone(),
            image_id: Some(image_id),
        });
        media.uploaded.retain(|m| m.hash != *hash);
        lockfile.save(lockfile_path)?;
        println!("  {} icon set (image_id: {image_id})", "✓".green());
    }

    // The own icon, set back to the recorded image: no upload.
    if let (IconPlan::Restore { image_id }, true) = (&plan.icon, own) {
        println!("\n{} icon to image {image_id}...", "Setting".cyan().bold());
        client.set_place_icon(*image_id).await?;
        println!("  {} icon set (image_id: {image_id})", "✓".green());
    }

    // The own icon, removed.
    if let (IconPlan::Remove, true) = (&plan.icon, own) {
        println!("\n{} icon...", "Removing".cyan().bold());
        client.clear_place_icon().await?;
        lockfile.env_mut(env).media.icon = None;
        lockfile.save(lockfile_path)?;
        println!("  {} icon removed", "✓".green());
    }

    // A translation's icon.
    if let (IconPlan::Upload { bytes, hash, path }, None) = (&plan.icon, &owner) {
        println!("\n{} icon: {}", "Uploading".cyan().bold(), path.display());
        let resp = client.upload_icon(bytes.clone()).await?;
        lockfile.env_mut(env).media.icon = Some(MediaLock {
            hash: hash.clone(),
            image_id: resp.image_id,
        });
        lockfile.save(lockfile_path)?;
        println!(
            "  {} icon uploaded (image_id: {})",
            "✓".green(),
            resp.image_id
                .map(|id| id.to_string())
                .unwrap_or_else(|| "?".to_string())
        );
    }

    // The experience's own thumbnails: one list on the start place.
    if let (false, Some(owner)) = (plan.thumbnails.is_empty(), &owner) {
        apply_own_thumbnails(
            client,
            owner,
            &plan.thumbnails,
            lockfile,
            lockfile_path,
            env,
        )
        .await?;
    }

    // A translation's thumbnails. Each delete/upload is persisted to the
    // lockfile right after its API call so a crash mid-loop leaves remote and
    // lockfile in sync.
    if !plan.thumbnails.is_empty() && client.media_target() != MediaSet::Own {
        println!("\n{} thumbnails...", "Syncing".cyan().bold());

        for image_id in &plan.thumbnails.deletes {
            println!("  Deleting thumbnail {}", image_id);
            client.delete_thumbnail(*image_id).await?;
            lockfile
                .env_mut(env)
                .media
                .thumbnails
                .retain(|m| m.image_id != Some(*image_id));
            lockfile.save(lockfile_path)?;
        }

        let mut new_image_ids: Vec<Option<u64>> = Vec::with_capacity(plan.thumbnails.uploads.len());
        for upload in &plan.thumbnails.uploads {
            println!("  Uploading {}", upload.path.display());
            let image_id = client.upload_thumbnail(upload.bytes.clone()).await?;
            lockfile.env_mut(env).media.thumbnails.push(MediaLock {
                hash: upload.hash.clone(),
                image_id: Some(image_id),
            });
            lockfile.save(lockfile_path)?;
            new_image_ids.push(Some(image_id));
        }

        // Post-op order = whatever the lockfile reflects right now (deletes
        // removed, uploads appended). Compare to desired order from the plan.
        let post: Vec<u64> = lockfile
            .env_view(env)
            .media
            .thumbnails
            .iter()
            .filter_map(|m| m.image_id)
            .collect();
        let want = desired_order(&plan.thumbnails, &new_image_ids);
        if !want.is_empty() && want != post {
            println!("  Reordering thumbnails: {:?}", want);
            client.reorder_thumbnails(&want).await?;
            // Mirror the new order in the lockfile so it matches Roblox.
            let order_index: std::collections::HashMap<u64, usize> =
                want.iter().enumerate().map(|(i, id)| (*id, i)).collect();
            lockfile.env_mut(env).media.thumbnails.sort_by_key(|m| {
                m.image_id
                    .and_then(|id| order_index.get(&id))
                    .copied()
                    .unwrap_or(usize::MAX)
            });
            lockfile.save(lockfile_path)?;
        }

        println!("  {} thumbnails synced", "✓".green());
    }

    if !plan.home_thumbnails.is_empty() {
        apply_home_thumbnails(client, &plan.home_thumbnails, lockfile, lockfile_path, env).await?;
    }

    println!("\n{}", "Sync complete.".green().bold());
    Ok(())
}

/// How many thumbnails the experience page takes. The spec gives no figure for
/// `previews`; this is the limit `Config::validate_media_paths` already holds
/// the declared list to.
const MAX_THUMBNAILS: usize = 10;

/// One image to upload for the experience's own media.
struct Upload<'a> {
    bytes: &'a [u8],
    hash: &'a str,
    name: &'a str,
}

/// Upload an image for the experience's own media, or reuse the one an
/// earlier run uploaded and never attached, and record it in the lockfile's
/// `uploaded` list straight away.
///
/// Roblox cannot delete an uploaded image. Recorded before the call that
/// attaches it, a failure of that call costs nothing on the next run: the
/// image is found here by hash and attached then.
async fn upload_once(
    client: &RbxClient,
    owner: &crate::api::place_media::ImageCreator,
    upload: Upload<'_>,
    lockfile: &mut Lockfile,
    lockfile_path: &std::path::Path,
    env: &str,
) -> Result<u64> {
    let earlier = lockfile
        .env_view(env)
        .media
        .uploaded
        .iter()
        .find(|m| m.hash == upload.hash)
        .and_then(|m| m.image_id);
    if let Some(image_id) = earlier {
        println!("  Reusing image {image_id}, uploaded by an earlier run");
        return Ok(image_id);
    }
    let image = client
        .upload_image_asset(upload.bytes, owner, upload.name)
        .await
        .with_context(|| format!("uploading the {}", upload.name.to_lowercase()))?;
    let image_id = image.id;
    if image.in_review {
        println!(
            "  {} image {image_id} is in moderation: players see it once Roblox approves it",
            "·".dimmed()
        );
    }
    lockfile.env_mut(env).media.uploaded.push(MediaLock {
        hash: upload.hash.to_string(),
        image_id: Some(image_id),
    });
    lockfile.save(lockfile_path)?;
    Ok(image_id)
}

/// The experience's own thumbnails: read the list Roblox holds, upload what
/// is new, then write the whole list to the start place's `previews` in one
/// call.
///
/// The read comes first, so that a key without `asset:read`, or a list that
/// would not fit, stops the run before any image is uploaded: an upload
/// cannot be undone.
///
/// Thumbnails on Roblox that the lockfile never knew (set in the Creator Hub,
/// or a video) are kept, after the declared ones. `previews` replaces the
/// whole list, and `sync` does not take off what it did not put there.
async fn apply_own_thumbnails(
    client: &RbxClient,
    owner: &crate::api::place_media::ImageCreator,
    plan: &crate::diff::ThumbnailPlan,
    lockfile: &mut Lockfile,
    lockfile_path: &std::path::Path,
    env: &str,
) -> Result<()> {
    use crate::api::place_media::Preview;
    use crate::diff::ThumbSlot;

    println!("\n{} thumbnails...", "Syncing".cyan().bold());
    let current = client.get_place_previews().await?;
    let known: std::collections::HashSet<u64> = lockfile
        .env_view(env)
        .media
        .thumbnails
        .iter()
        .filter_map(|m| m.image_id)
        .chain(plan.deletes.iter().copied())
        .collect();
    // Images an earlier run uploaded and may already have attached before it
    // failed: they are this file's, not unknown ones to keep.
    let known: std::collections::HashSet<u64> = known
        .into_iter()
        .chain(
            lockfile
                .env_view(env)
                .media
                .uploaded
                .iter()
                .filter_map(|m| m.image_id),
        )
        .collect();
    let foreign: Vec<Preview> = current
        .iter()
        .filter(|p| p.asset_id().is_none_or(|id| !known.contains(&id)))
        .cloned()
        .collect();
    if plan.slots.len() + foreign.len() > MAX_THUMBNAILS {
        let names: Vec<&str> = foreign.iter().map(|p| p.asset.as_str()).collect();
        bail!(
            "the experience page takes {MAX_THUMBNAILS} thumbnails, and this would make {}: \
             the {} declared, plus {} on Roblox that the lockfile does not know ({}), which \
             sync keeps. Nothing was uploaded. Remove those in the Creator Hub, or declare \
             fewer.",
            plan.slots.len() + foreign.len(),
            plan.slots.len(),
            foreign.len(),
            names.join(", ")
        );
    }

    let mut new_image_ids: Vec<Option<u64>> = Vec::with_capacity(plan.uploads.len());
    for upload in &plan.uploads {
        println!("  Uploading {}", upload.path.display());
        let image_id = upload_once(
            client,
            owner,
            Upload {
                bytes: &upload.bytes,
                hash: &upload.hash,
                name: "Experience thumbnail",
            },
            lockfile,
            lockfile_path,
            env,
        )
        .await?;
        new_image_ids.push(Some(image_id));
    }

    let want = desired_order(plan, &new_image_ids);
    // Declared ones first, keeping the alt text Roblox already holds for them.
    let mut list: Vec<Preview> = want
        .iter()
        .map(|id| {
            current
                .iter()
                .find(|p| p.asset_id() == Some(*id))
                .cloned()
                .unwrap_or_else(|| Preview::image(*id))
        })
        .collect();
    if !foreign.is_empty() {
        println!(
            "  Keeping {} thumbnail(s) the lockfile does not know, after the declared ones",
            foreign.len()
        );
    }
    list.extend(foreign);
    for id in &plan.deletes {
        println!("  Removing thumbnail {id}");
    }

    if list != current {
        client.set_place_previews(&list).await?;
    }

    // What the place now lists, in order, with the hash each image came from.
    let mut entries: Vec<MediaLock> = Vec::with_capacity(plan.slots.len());
    for (index, slot) in plan.slots.iter().enumerate() {
        match slot {
            ThumbSlot::Keep { hash, image_id } => entries.push(MediaLock {
                hash: hash.clone(),
                image_id: Some(*image_id),
            }),
            ThumbSlot::NewUpload { hash } => {
                let id = plan
                    .uploads
                    .iter()
                    .zip(&new_image_ids)
                    .find(|(u, _)| u.slot_index == index)
                    .and_then(|(_, id)| *id);
                if id.is_some() {
                    entries.push(MediaLock {
                        hash: hash.clone(),
                        image_id: id,
                    });
                }
            }
        }
    }
    let media = &mut lockfile.env_mut(env).media;
    media
        .uploaded
        .retain(|m| !entries.iter().any(|e| e.hash == m.hash));
    media.thumbnails = entries;
    lockfile.save(lockfile_path)?;
    println!("  {} thumbnails synced", "✓".green());
    Ok(())
}

/// The Home Page: upload, point the active configuration at the declared list,
/// then remove what it no longer lists.
///
/// In that order, so that at no point does the configuration name a thumbnail
/// that is gone. The lockfile is written after the configuration call rather
/// than per upload: an uploaded image that never made it into the
/// configuration is not one `sync` should consider in place.
async fn apply_home_thumbnails(
    client: &RbxClient,
    plan: &crate::diff::HomeThumbnailPlan,
    lockfile: &mut Lockfile,
    lockfile_path: &std::path::Path,
    env: &str,
) -> Result<()> {
    use crate::diff::HomeSlot;
    use crate::lockfile::HomeThumbnailLock;

    println!("\n{} home page thumbnails...", "Syncing".cyan().bold());

    // One request for every new file. The names only have to be unique
    // within it, and are what the reply is keyed by.
    let files: Vec<(String, Vec<u8>)> = plan
        .uploads
        .iter()
        .enumerate()
        .map(|(i, upload)| (format!("home_{}.png", i + 1), upload.bytes.clone()))
        .collect();
    // The ids made for each hash, in upload order. A file declared twice is
    // uploaded twice, so its hash queues two ids and each `New` slot below
    // takes the next one.
    let mut pending: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    if !files.is_empty() {
        for upload in &plan.uploads {
            println!("  Uploading {}", upload.path.display());
        }
        let uploaded = client.upload_home_thumbnails(&files).await?;
        for ((name, _), upload) in files.iter().zip(&plan.uploads) {
            let id = uploaded
                .get(name)
                .and_then(|u| u.homepage_thumbnail_id.clone())
                .ok_or_else(|| {
                    anyhow::anyhow!("Roblox returned no id for {}", upload.path.display())
                })?;
            pending.entry(upload.hash.clone()).or_default().push(id);
        }
    }
    let mut entries: Vec<HomeThumbnailLock> = Vec::new();
    for slot in &plan.slots {
        match slot {
            HomeSlot::Keep { hash, id } => entries.push(HomeThumbnailLock {
                hash: hash.clone(),
                homepage_thumbnail_id: id.clone(),
            }),
            HomeSlot::New { hash } => {
                let id = pending
                    .get_mut(hash)
                    .and_then(|ids| (!ids.is_empty()).then(|| ids.remove(0)))
                    .ok_or_else(|| {
                        anyhow::anyhow!("no uploaded id for a declared Home Page file")
                    })?;
                entries.push(HomeThumbnailLock {
                    hash: hash.clone(),
                    homepage_thumbnail_id: id,
                });
            }
        }
    }
    let ids: Vec<String> = entries
        .iter()
        .map(|e| e.homepage_thumbnail_id.clone())
        .collect();

    let active = client.active_home_config().await?;
    match &active {
        Some(config) if config.homepage_thumbnail_ids == ids => {
            println!("  · the active configuration already lists these");
        }
        Some(_) => {
            println!("  Updating the active personalization configuration");
            client.set_home_config(active.as_ref(), &ids).await?;
        }
        None => {
            println!("  Creating a personalization configuration (none was active)");
            client.set_home_config(None, &ids).await?;
        }
    }
    lockfile.env_mut(env).media.home_thumbnails = entries;
    lockfile.save(lockfile_path)?;

    if !plan.deletes.is_empty() {
        println!("  Removing {} home page thumbnail(s)", plan.deletes.len());
        client.delete_home_thumbnails(&plan.deletes).await?;
    }

    println!("  {} home page thumbnails synced", "✓".green());
    Ok(())
}

/// Drop thumbnail lock entries carrying no `image_id`, returning how many went.
///
/// Such an entry records an upload whose response never came back with an id.
/// It is inert in every direction: `build_thumbnail_plan` cannot delete it
/// (there is no remote image), cannot reorder it (reordering is keyed on the
/// id), and re-uploads the file anyway when the hash still matches something
/// declared, so keeping it prevents nothing and enables nothing. What it does
/// do is survive, because `sync` only ever removed entries inside its deletes
/// loop, which is keyed on `image_id` and therefore skips exactly these.
///
/// A free function rather than inline so it can be tested: `sync::run` needs a
/// live client and this needs none.
fn prune_imageless_thumbnails(thumbnails: &mut Vec<MediaLock>) -> usize {
    let dropped = imageless_thumbnails(thumbnails);
    thumbnails.retain(|m| m.image_id.is_some());
    dropped
}

/// How many entries [`prune_imageless_thumbnails`] would drop.
///
/// Counted separately so `--dry-run` can report the number without writing,
/// and so the "nothing to do" line is not printed on a run that did something.
/// Say that the lockfile's media ids are being planned around, and where the
/// images they name actually are.
///
/// Those images stay on Roblox: `sync` cannot delete what it cannot address,
/// and guessing would be worse. Naming them is what lets somebody remove them
/// by hand rather than discover them later.
fn report_foreign_media(lock: &MediaLockfile, target: &MediaSet) {
    let ids: Vec<String> = lock
        .thumbnails
        .iter()
        .filter_map(|m| m.image_id)
        .map(|id| id.to_string())
        .collect();
    let recorded_for = match lock.written_for.as_deref() {
        Some("own") => "the experience's own media".to_string(),
        Some(code) => format!("the {code} translation"),
        // Before 0.10.1 every sync wrote a translation, for the
        // `language_code` then in effect, `en_us` unless set otherwise.
        None => "a translation (en_us unless language_code said otherwise), by a version \
                 before 0.10.1"
            .to_string(),
    };
    println!(
        "\n{} the lockfile's media was recorded for {recorded_for}, and this sync writes {}. \
         Those images are left on Roblox untouched{}, and {} is uploaded from scratch. \
         Remove the old ones in the Creator Hub if you do not want them.",
        "Media:".yellow().bold(),
        target.describe(),
        if ids.is_empty() {
            String::new()
        } else {
            format!(" (thumbnail ids {})", ids.join(", "))
        },
        target.describe(),
    );
}

/// The checks that need Roblox's answer, made before anything is written.
///
/// A translation for the experience's source language is refused here, with
/// the way out, rather than by Roblox halfway through a sync. Thumbnails
/// Roblox holds in the target set that the lockfile does not know of are
/// reported: they are what a failed or interrupted sync leaves behind, and
/// nothing else will ever mention them.
///
/// Both reads are anonymous, and a failure of either is reported and does not
/// stop the sync: they guard against a mistake, they are not the write.
async fn check_media_target(
    universe_id: u64,
    place_id: u64,
    media: &MediaConfig,
    lock: &MediaLockfile,
) -> Result<()> {
    let reader = RbxClient::new(
        None,
        None,
        universe_id,
        place_id,
        media.bleed,
        media.language_code.clone(),
    );
    let target = media.target();

    if let MediaSet::Translation(code) = &target {
        match reader.source_language().await {
            Ok(source) if source.eq_ignore_ascii_case(code) => bail!(
                "language_code = \"{code}\" is this experience's source language, and Roblox \
                 refuses translations for the source language (400 \"You can't update \
                 translations for source language\"). The experience's own media is what \
                 `rbx meta` writes with language_code left unset: remove the key."
            ),
            // Not dimmed. This is the line that says the thumbnails will not be
            // on the Creator Hub's thumbnails page, and a grey line is one
            // that gets skipped: it was, the first time it existed.
            Ok(source) => println!(
                "\n{} this env writes the {code} {}, shown only to players in that language \
                 in place of the experience's own, and visible in the Creator Hub only if that \
                 language was added under Localization. The thumbnails page shows the experience's own \
                 media (source language {source}), which is written with language_code left \
                 unset.",
                "Media:".yellow().bold(),
                "translation".bold(),
            ),
            Err(e) => println!(
                "{}",
                format!("media: could not read the source language ({e:#}); carrying on").dimmed()
            ),
        }
    }

    match reader.remote_thumbnail_ids().await {
        Ok(remote) => {
            let tracked: Vec<u64> = lock.thumbnails.iter().filter_map(|m| m.image_id).collect();
            let untracked: Vec<String> = remote
                .iter()
                .filter(|id| !tracked.contains(id))
                .map(|id| id.to_string())
                .collect();
            if !untracked.is_empty() {
                let consequence = if target == MediaSet::Own {
                    "so sync keeps them, after the ones this file declares"
                } else {
                    "so no sync will order or delete them"
                };
                println!(
                    "\n{} {} thumbnail(s) in {} are not in the lockfile, {consequence}: {}. \
                     Remove them in the Creator Hub, or Roblox keeps them beside the ones this \
                     file declares.",
                    "Media:".yellow().bold(),
                    untracked.len(),
                    target.describe(),
                    untracked.join(", ")
                );
            }
        }
        Err(e) => println!(
            "{}",
            format!("media: could not list the thumbnails on Roblox ({e:#}); carrying on").dimmed()
        ),
    }
    Ok(())
}

fn imageless_thumbnails(thumbnails: &[MediaLock]) -> usize {
    thumbnails.iter().filter(|m| m.image_id.is_none()).count()
}

/// Refuse own media on a place that is not the universe's start place.
///
/// The universe read in the planning pass names it, so this costs no call,
/// and runs before anything is written: a wrong `place_id` found at the
/// media step would leave the rest of the run applied.
fn check_start_place(
    universe: &crate::api::models::Universe,
    universe_id: u64,
    place_id: u64,
) -> Result<()> {
    let root = universe
        .root_place
        .as_deref()
        .and_then(|p| p.rsplit('/').next())
        .and_then(|id| id.parse::<u64>().ok());
    match root {
        Some(root) if root != place_id => bail!(
            "place {place_id} is not the start place of universe {universe_id} (that is \
             {root}). The experience's icon and thumbnails are the start place's: set the env's \
             place_id to {root}, or nothing written there shows on the experience page. \
             Nothing was written."
        ),
        _ => Ok(()),
    }
}

/// The hashes of the own icon and thumbnails the config declares: the plan
/// holds every declared thumbnail as a slot, and the icon as an upload, or
/// as the lockfile's when it did not change.
fn declared_hashes<'a>(
    plan: &'a SyncPlan,
    lock: &'a MediaLockfile,
) -> std::collections::HashSet<&'a str> {
    use crate::diff::ThumbSlot;
    let icon = match &plan.icon {
        IconPlan::Upload { hash, .. } => Some(hash.as_str()),
        IconPlan::None | IconPlan::Restore { .. } => lock.icon.as_ref().map(|m| m.hash.as_str()),
        IconPlan::Remove => None,
    };
    plan.thumbnails
        .slots
        .iter()
        .map(|slot| match slot {
            ThumbSlot::Keep { hash, .. } | ThumbSlot::NewUpload { hash } => hash.as_str(),
        })
        .chain(icon)
        .collect()
}

fn print_plan(plan: &SyncPlan, env: &str, has_cookie: bool) {
    if plan.is_empty() {
        return;
    }

    println!(
        "{} env: {}",
        "Planned changes for".bold(),
        env.cyan().bold()
    );

    if let Some(patch) = &plan.universe_patch {
        println!("\n  {} universe:", "▸".cyan());
        for d in &patch.descriptions {
            println!("    • {}", d);
        }
    }

    if let Some(patch) = &plan.place_patch {
        println!("\n  {} place:", "▸".cyan());
        for d in &patch.descriptions {
            println!("    • {}", d);
        }
    }

    if let Some(patch) = &plan.place_legacy_patch {
        println!("\n  {} place (legacy, cookie):", "▸".cyan());
        for d in &patch.descriptions {
            println!("    • {}", d);
        }
    }

    if let Some(patch) = &plan.universe_legacy_patch {
        println!("\n  {} universe config (legacy, cookie):", "▸".cyan());
        for d in &patch.descriptions {
            println!("    • {}", d);
        }
    }

    if let Some(v) = &plan.visibility_change {
        let credential = match (v, &plan.visibility_audience) {
            (Access::Limited(_), _) => "cookie",
            (_, Some(_)) if has_cookie => "key, audience via cookie",
            (_, Some(_)) => "key, audience needs a cookie",
            (_, None) => "key",
        };
        println!("\n  {} visibility ({credential}): → {}", "▸".cyan(), v);
        if let Some(audiences) = &plan.visibility_audience {
            let fix = match v {
                Access::Public => "set Audience to Everyone once in the Creator Hub",
                _ => "remove Playtesters under Audience in the Creator Hub",
            };
            println!(
                "    {}",
                format!(
                    "the audience is {}, which the key cannot change; a cookie writes it, \
                     or {fix}",
                    audience_names(audiences)
                )
                .dimmed()
            );
        }
    }

    if let Some(b) = plan.beta_mode_change {
        println!("\n  {} beta_mode (cookie): → {}", "▸".cyan(), b);
    }

    match &plan.icon {
        IconPlan::None => {}
        IconPlan::Restore { .. } | IconPlan::Remove => {
            if let Some(line) = plan.icon.describe() {
                println!("\n  {} {line}", "▸".cyan());
            }
        }
        IconPlan::Upload { path, bytes, .. } => {
            println!(
                "\n  {} icon: upload {}",
                "▸".cyan(),
                path.display().to_string().yellow()
            );
            // Roblox takes a non-square icon without complaint and fits it
            // into a square, leaving the rest empty: a 16:9 image becomes an
            // icon whose bottom half is blank. Said here, before the upload,
            // because nothing after it will.
            if let Ok((width, height)) = rbx_core::image::dimensions(bytes) {
                if width != height {
                    println!(
                        "    {} the icon is {width} x {height}, not square. Roblox fits it into \
                         a square and leaves the rest empty; 512 x 512 is the size it shows.",
                        "warning:".yellow().bold()
                    );
                }
            }
        }
    }

    if !plan.thumbnails.is_empty() {
        println!("\n  {} thumbnails:", "▸".cyan());
        for id in &plan.thumbnails.deletes {
            println!("    • delete image {}", id);
        }
        for upload in &plan.thumbnails.uploads {
            println!(
                "    • upload {}",
                upload.path.display().to_string().yellow()
            );
        }
        if plan.thumbnails.needs_reorder {
            println!("    • reorder to match config order");
        }
    }

    let home = &plan.home_thumbnails;
    if !home.is_empty() {
        println!("\n  {} home page thumbnails:", "▸".cyan());
        for upload in &home.uploads {
            println!("    • upload {}", upload.path.display());
        }
        for id in &home.deletes {
            println!("    • remove {id}");
        }
        println!(
            "    • set the active personalization configuration to these {}",
            home.slots.len()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock(hash: &str, image_id: Option<u64>) -> MediaLock {
        MediaLock {
            hash: hash.to_string(),
            image_id,
        }
    }

    /// #22. The entry that survived every sync: no `image_id`, no longer
    /// declared, so no plan entry could ever reach it.
    #[test]
    fn an_entry_with_no_image_id_is_pruned() {
        let mut thumbnails = vec![lock("gone", None)];

        assert_eq!(prune_imageless_thumbnails(&mut thumbnails), 1);
        assert!(thumbnails.is_empty());
    }

    #[test]
    fn entries_with_an_image_id_are_left_alone() {
        let mut thumbnails = vec![lock("a", Some(10)), lock("b", Some(20))];

        assert_eq!(prune_imageless_thumbnails(&mut thumbnails), 0);
        assert_eq!(thumbnails.len(), 2);
    }

    /// Order is the thing the lockfile carries beyond the ids themselves
    /// (`sync` mirrors Roblox's thumbnail order into it) so pruning must not
    /// disturb the entries it keeps.
    #[test]
    fn pruning_preserves_the_order_of_what_it_keeps() {
        let mut thumbnails = vec![
            lock("a", Some(10)),
            lock("dead", None),
            lock("b", Some(20)),
            lock("also-dead", None),
            lock("c", Some(30)),
        ];

        assert_eq!(prune_imageless_thumbnails(&mut thumbnails), 2);
        assert_eq!(
            thumbnails
                .iter()
                .filter_map(|m| m.image_id)
                .collect::<Vec<_>>(),
            vec![10, 20, 30]
        );
    }

    /// A hash still declared in the config is not a reason to keep the entry:
    /// `build_thumbnail_plan` re-uploads it either way, and the fresh upload
    /// writes its own entry with the id this one lacks.
    #[test]
    fn a_matched_hash_does_not_save_an_entry_that_has_no_id() {
        let mut thumbnails = vec![lock("still-declared", None)];

        assert_eq!(prune_imageless_thumbnails(&mut thumbnails), 1);
        assert!(thumbnails.is_empty());
    }

    #[test]
    fn an_empty_lockfile_is_left_empty() {
        let mut thumbnails: Vec<MediaLock> = Vec::new();

        assert_eq!(prune_imageless_thumbnails(&mut thumbnails), 0);
        assert!(thumbnails.is_empty());
    }

    /// The count has to agree with what the prune actually removes: it is what
    /// `--dry-run` reports and what decides whether "nothing to do" is printed.
    #[test]
    fn the_count_matches_what_the_prune_removes() {
        let mut thumbnails = vec![lock("a", Some(1)), lock("x", None), lock("y", None)];

        let counted = imageless_thumbnails(&thumbnails);
        let removed = prune_imageless_thumbnails(&mut thumbnails);

        assert_eq!(counted, removed);
        assert_eq!(removed, 2);
    }

    #[test]
    fn counting_does_not_modify_anything() {
        let thumbnails = vec![lock("a", Some(1)), lock("x", None)];

        assert_eq!(imageless_thumbnails(&thumbnails), 1);
        assert_eq!(thumbnails.len(), 2, "counting must not prune");
    }
}

/// Roblox as a test says it is, in place of [`Live`].
#[cfg(test)]
mod canned {
    use super::*;
    use serde_json::{json, Value};

    /// One answer per universe id.
    pub(super) struct Canned(pub Box<dyn Fn(u64) -> RemoteRead>);

    impl Canned {
        /// The same answer whatever is asked.
        pub(super) fn always(read: impl Fn() -> RemoteRead + 'static) -> Self {
            Self(Box::new(move |_| read()))
        }
    }

    impl Roblox for Canned {
        async fn read(
            &self,
            universe_id: u64,
            _place_id: u64,
            _media: &MediaConfig,
            _cookie: Option<&str>,
        ) -> Result<RemoteRead> {
            Ok((self.0)(universe_id))
        }

        async fn place_icon(&self, _universe_id: u64, _place_id: u64) -> Result<Option<u64>> {
            Ok(None)
        }
    }

    /// What Roblox answers, built the way it arrives: as JSON. Nothing a
    /// cookie reads is confirmed.
    pub(super) fn read(universe: Value, place: Value) -> RemoteRead {
        RemoteRead {
            universe: serde_json::from_value(universe).expect("a universe"),
            place: serde_json::from_value(place).expect("a place"),
            server_fill: None,
            allow_copying: None,
            universe_config: Default::default(),
            beta_mode: None,
            access: None,
            audiences: None,
        }
    }

    /// A place named `name`, and nothing else.
    pub(super) fn place_named(name: &str) -> RemoteRead {
        read(json!({}), json!({ "displayName": name }))
    }
}

#[cfg(test)]
mod newer_tests;

/// Running against several envs at once: what is visited, and what is asked.
#[cfg(test)]
mod fan_out_tests {
    use super::canned::{place_named, Canned};
    use super::*;
    use crate::lockfile::{EnvLock, GameLock, LOCKFILE_VERSION};
    use rbx_core::GlobalFlags;
    use tempfile::TempDir;

    const PLACES: &str = r#"
[dev]
universe_id = 100
[dev.places]
main = 200

[staging]
universe_id = 150
confirm = true
[staging.places]
main = 250
"#;

    /// Two envs declaring one name, recorded in the lockfile under whatever
    /// `staging_universe` says: pass the real id for a consistent repo, another
    /// one to make `staging` refuse.
    fn two_env_repo(staging_universe: u64) -> TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("rbxplace.toml"), PLACES).expect("write places");
        std::fs::write(
            dir.path().join("rbxmeta.toml"),
            "[game]\nname = \"Declared\"\n",
        )
        .expect("write config");

        let mut lockfile = Lockfile {
            version: LOCKFILE_VERSION,
            ..Default::default()
        };
        for (env, universe_id, place_id) in [("dev", 100, 200), ("staging", staging_universe, 250)]
        {
            lockfile.envs.insert(
                env.to_string(),
                EnvLock {
                    universe_id,
                    place_id,
                    game: GameLock {
                        // Not "Declared": every env has a plan, so a dry run
                        // reaches the end rather than exiting early.
                        name: Some("Synced".to_string()),
                        ..Default::default()
                    },
                    media: Default::default(),
                },
            );
        }
        lockfile
            .save(&dir.path().join(LOCKFILE_NAME))
            .expect("save the lockfile");
        dir
    }

    async fn dry_run(dir: &TempDir, env: &str) -> Result<()> {
        let global = GlobalFlags {
            api_key: None,
            cookie: None,
            no_auto_cookie: true,
            auto_cookie: false,
            env: Some(env.to_string()),
            place: None,
            places: dir.path().join("rbxplace.toml"),
            universe_id: None,
            place_id: Vec::new(),
        };
        let ctx = MetaCtx {
            config: dir.path().join("rbxmeta.toml"),
            global: &global,
        };
        // Roblox holds what the lockfile recorded, so the plan is the config's
        // own change and nothing was changed on Roblox's side.
        run_with(
            &ctx,
            Options {
                dry_run: true,
                yes: true,
                overwrite_newer: false,
            },
            &|| None,
            &Canned::always(|| place_named("Synced")),
        )
        .await
    }

    #[tokio::test]
    async fn every_env_is_planned() {
        let dir = two_env_repo(150);
        dry_run(&dir, "all").await.expect("both envs plan cleanly");
    }

    /// The last env is reached, not just the first: `staging` sorts second and
    /// its lockfile section describes another universe, which the planning pass
    /// refuses. A loop that stopped after `dev` would report success here.
    #[tokio::test]
    async fn the_planning_pass_reaches_the_last_env() {
        let dir = two_env_repo(999);

        let err = dry_run(&dir, "all")
            .await
            .expect_err("staging's section points elsewhere");
        let text = format!("{err:#}");
        assert!(text.contains("env 'staging'"), "names the env: {text}");
        assert!(text.contains("999"), "and what it tracks: {text}");
    }

    /// A single-env run is untouched by any of this: it plans one env, writes
    /// nothing on a dry run, and never looks at the other env's section (which
    /// here describes another universe and would refuse if it did).
    #[tokio::test]
    async fn a_single_env_dry_run_touches_one_env_and_writes_nothing() {
        let dir = two_env_repo(999);
        let lockfile_path = dir.path().join(LOCKFILE_NAME);
        let before = std::fs::read(&lockfile_path).expect("read the lockfile");

        dry_run(&dir, "dev").await.expect("dev plans cleanly");

        assert_eq!(
            std::fs::read(&lockfile_path).expect("read the lockfile"),
            before,
            "a dry run writes nothing"
        );
    }

    /// One question for the whole run. The single-env rendering is the wording
    /// this command has always used, which is what keeps a one-env sync
    /// unchanged; several envs go in the same slot rather than becoming one
    /// prompt each, because a second prompt is only reached once the first env
    /// has already been written.
    #[test]
    fn the_prompt_names_every_env_it_will_write() {
        assert_eq!(apply_prompt(&["dev"]), "Apply planned changes to [dev]?");
        assert_eq!(
            apply_prompt(&["dev", "staging"]),
            "Apply planned changes to [dev, staging]?"
        );
    }

    /// The gate is on if any env asked for it: the env that set `confirm` is
    /// still being written, whatever else the run covers.
    #[test]
    fn one_env_asking_for_confirmation_gates_the_whole_run() {
        let dir = two_env_repo(150);
        let places = dir.path().join("rbxplace.toml");

        assert!(!any_env_requires_confirm(&places, &["dev"]));
        assert!(any_env_requires_confirm(&places, &["staging"]));
        assert!(any_env_requires_confirm(&places, &["dev", "staging"]));
    }

    /// Standalone mode reaches this with a path that does not exist, and an
    /// absent rbxplace.toml is not a reason to refuse to sync `[experience]`.
    #[test]
    fn a_missing_places_file_gates_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");

        assert!(!any_env_requires_confirm(
            &dir.path().join("rbxplace.toml"),
            &["dev"]
        ));
    }
}

#[cfg(test)]
mod ordering_tests {
    use super::*;
    use crate::config::{Access, Audience};
    use crate::diff::UniversePatch;
    use serde_json::json;
    use wiremock::matchers::path_regex;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const UNIVERSE: u64 = 111;
    const PLACE: u64 = 222;

    /// Open Cloud and `develop` point at the same mock. Their paths do not
    /// overlap (`/cloud/v2/...` against `/v1/...` and `/v2/...`), so one server
    /// can record the interleaving of the two services, which is the whole
    /// point: the ordering under test spans both.
    ///
    /// The session check goes to a third server on purpose. It is a different
    /// question with a different answer, and keeping it off the recording
    /// server is what lets these tests keep asserting positions in the sequence
    /// of *writes* rather than counting a preflight into them.
    fn client(server: &MockServer, session: &MockServer, cookie: &str) -> RbxClient {
        RbxClient::new(
            Some("test-key".into()),
            Some(cookie.into()),
            UNIVERSE,
            PLACE,
            false,
            None,
        )
        .with_base_url(server.uri())
        .with_legacy_base_url(server.uri())
        .with_users_base_url(session.uri())
    }

    /// A `users.roblox.com` that answers `status` for the session check.
    async fn session_service(status: u16) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(path_regex("/v1/users/authenticated"))
            .respond_with(
                ResponseTemplate::new(status).set_body_json(json!({ "id": 42, "name": "tester" })),
            )
            .mount(&server)
            .await;
        server
    }

    /// Answer anything, so the sequence runs to the end and every request is
    /// recorded. What is asserted is the order they arrived in, not the
    /// responses.
    async fn accept_everything(server: &MockServer) {
        Mock::given(path_regex(".*"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(server)
            .await;
    }

    /// The anonymous read-back that follows a key switch, answering `active`
    /// and `audiences`. Mounted above `accept_everything`, whose `{}` would
    /// read as an unknown state and fail the switch.
    async fn state_reads(server: &MockServer, active: bool, audiences: &[u8]) {
        Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/v1/universes/{UNIVERSE}"
            )))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({ "isActive": active, "audiences": audiences })),
            )
            .with_priority(1)
            .mount(server)
            .await;
    }

    async fn paths_in_order(server: &MockServer) -> Vec<String> {
        server
            .received_requests()
            .await
            .expect("the mock server records requests")
            .iter()
            .map(|r| r.url.path().to_string())
            .collect()
    }

    fn universe_patch() -> Option<UniversePatch> {
        Some(UniversePatch {
            body: json!({ "displayName": "New" }),
            mask: vec!["displayName"],
            descriptions: vec!["name".into()],
        })
    }

    async fn apply(plan: &SyncPlan, server: &MockServer) -> Vec<String> {
        // A cookie unique to this call: the session verdict is cached per
        // process, and these tests run in parallel in one binary.
        let cookie = format!("live-{}", server.uri());
        let session = session_service(200).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let lockfile_path = dir.path().join(LOCKFILE_NAME);
        let mut lockfile = Lockfile::default();

        apply_plan(
            &client(server, &session, &cookie),
            plan,
            &Game::default(),
            ApplyTarget {
                env: "test",
                universe_id: UNIVERSE,
                place_id: PLACE,
            },
            &mut lockfile,
            &lockfile_path,
        )
        .await
        .expect("apply_plan");

        paths_in_order(server).await
    }

    /// The avatar echo is read from a response that used to be discarded, so
    /// the wiring is worth one test: the run completes, and the lockfile
    /// records the hash the patch carried rather than one recomputed from a
    /// file that may have changed since.
    #[tokio::test]
    async fn an_avatar_echo_is_read_without_failing_the_sync() {
        let server = MockServer::start().await;
        // Mounted first: wiremock takes the earliest matching mock, and
        // `accept_everything` below would otherwise answer this path with `{}`.
        Mock::given(path_regex(r".*/v2/universes/.*/configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                // One key sent back, one silently dropped.
                "engineAvatarSettings": r#"{"AvatarRules":{"AvatarType":1}}"#
            })))
            .mount(&server)
            .await;
        accept_everything(&server).await;

        let plan = SyncPlan {
            universe_legacy_patch: Some(crate::diff::UniverseLegacyPatch {
                body: json!({
                    "engineAvatarSettings":
                        r#"{"AvatarRules":{"AvatarType":1,"AvatarTpye":2}}"#
                }),
                descriptions: vec!["engine_avatar_settings".into()],
                engine_avatar_settings_hash: Some("deadbeef".into()),
            }),
            ..SyncPlan::default()
        };

        let cookie = format!("live-{}", server.uri());
        let session = session_service(200).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let lockfile_path = dir.path().join(LOCKFILE_NAME);
        let mut lockfile = Lockfile::default();

        apply_plan(
            &client(&server, &session, &cookie),
            &plan,
            &Game::default(),
            ApplyTarget {
                env: "test",
                universe_id: UNIVERSE,
                place_id: PLACE,
            },
            &mut lockfile,
            &lockfile_path,
        )
        .await
        .expect("a dropped key is a warning, not a failed sync");

        assert_eq!(
            lockfile.env_view("test").game.engine_avatar_settings_hash,
            Some("deadbeef".to_string()),
            "the hash recorded is the one the patch carried"
        );
    }

    /// From the config to the wire: the toggle reaches the legacy PATCH with
    /// the `is` prefix the read uses, and the lockfile records it once sent.
    #[tokio::test]
    async fn the_mesh_and_image_toggle_is_sent_and_recorded() {
        let server = MockServer::start().await;
        accept_everything(&server).await;
        let game = Game {
            mesh_and_image_apis_allowed: Some(true),
            ..Game::default()
        };
        let plan = build_plan(
            &game,
            &MediaConfig::default(),
            &GameLock::default(),
            &MediaLockfile::default(),
            std::path::Path::new("."),
        )
        .expect("a plan with no media never reads a file");
        let session = session_service(200).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut lockfile = Lockfile::default();

        apply_plan(
            &client(&server, &session, &format!("live-{}", server.uri())),
            &plan,
            &game,
            ApplyTarget {
                env: "test",
                universe_id: UNIVERSE,
                place_id: PLACE,
            },
            &mut lockfile,
            &dir.path().join(LOCKFILE_NAME),
        )
        .await
        .expect("apply_plan");

        let bodies: Vec<serde_json::Value> = server
            .received_requests()
            .await
            .expect("the mock server records requests")
            .iter()
            .filter(|r| r.url.path() == CONFIG)
            .filter_map(|r| serde_json::from_slice(&r.body).ok())
            .collect();
        assert_eq!(
            bodies,
            vec![json!({ "isMeshTextureApiAccessAllowed": true })]
        );
        assert_eq!(
            lockfile.env_view("test").game.mesh_and_image_apis_allowed,
            Some(true)
        );
    }

    fn position(paths: &[String], needle: &str) -> usize {
        paths
            .iter()
            .position(|p| p.contains(needle))
            .unwrap_or_else(|| panic!("{needle} was never requested; got {paths:?}"))
    }

    /// Going public activates first. Roblox rejects
    /// `privateServerPriceRobux > 0` on a private universe, so a patch sent
    /// before the activate can fail on a universe that is about to be public.
    #[tokio::test]
    async fn going_public_activates_before_every_other_call() {
        let server = MockServer::start().await;
        state_reads(&server, true, &[4]).await;
        accept_everything(&server).await;

        let plan = SyncPlan {
            visibility_change: Some(Access::Public),
            universe_patch: universe_patch(),
            ..SyncPlan::default()
        };

        let paths = apply(&plan, &server).await;

        assert!(
            position(&paths, "/activate") < position(&paths, "/cloud/v2/universes"),
            "activate must come first, got {paths:?}"
        );
    }

    /// Going private deactivates last, for the mirror reason: the universe has
    /// to stay in its more permissive state until every other patch has landed.
    #[tokio::test]
    async fn going_private_deactivates_after_every_other_call() {
        let server = MockServer::start().await;
        state_reads(&server, false, &[1]).await;
        accept_everything(&server).await;

        let plan = SyncPlan {
            visibility_change: Some(Access::Private),
            universe_patch: universe_patch(),
            ..SyncPlan::default()
        };

        let paths = apply(&plan, &server).await;

        assert!(
            position(&paths, "/deactivate") > position(&paths, "/cloud/v2/universes"),
            "deactivate must come last, got {paths:?}"
        );
    }

    /// The two are not symmetric by accident, and a refactor that treated
    /// visibility as "one more patch in the list" would break exactly one of
    /// them. Asserting both against the same plan shape keeps that visible.
    #[tokio::test]
    async fn the_two_directions_put_the_visibility_call_on_opposite_sides() {
        let server = MockServer::start().await;
        state_reads(&server, true, &[4]).await;
        accept_everything(&server).await;
        let public = apply(
            &SyncPlan {
                visibility_change: Some(Access::Public),
                universe_patch: universe_patch(),
                ..SyncPlan::default()
            },
            &server,
        )
        .await;

        let other = MockServer::start().await;
        state_reads(&other, false, &[1]).await;
        accept_everything(&other).await;
        let private = apply(
            &SyncPlan {
                visibility_change: Some(Access::Private),
                universe_patch: universe_patch(),
                ..SyncPlan::default()
            },
            &other,
        )
        .await;

        // Each direction is the switch with the key and the anonymous
        // read-back; going public reads the audience first too. No audience
        // PATCH: that is `limited` only.
        let read_back = format!("/v1/universes/{UNIVERSE}");
        assert!(public[0].ends_with(&read_back), "{public:?}");
        assert_eq!(position(&public, "/activate"), 1, "{public:?}");
        assert!(public[2].ends_with(&read_back), "{public:?}");
        assert_eq!(
            position(&private, "/deactivate"),
            private.len() - 2,
            "{private:?}"
        );
        assert!(
            private[private.len() - 1].ends_with(&read_back),
            "{private:?}"
        );
        assert!(
            !public.iter().chain(&private).any(|p| p.contains(CONFIG)),
            "public and private send no audience: {public:?} {private:?}"
        );
    }

    /// Public and private are the key's now, so a plan whose only cookie
    /// work would have been one of them asks for no cookie. `limited` still
    /// does: its audience has no key route.
    #[test]
    fn only_a_limited_audience_needs_the_cookie() {
        let needs = |access: Access| {
            SyncPlan {
                visibility_change: Some(access),
                ..SyncPlan::default()
            }
            .needs_cookie()
        };
        assert!(!needs(Access::Public));
        assert!(!needs(Access::Private));
        assert!(needs(limited(&[Audience::Playtesters])));
    }

    /// An audience the key cannot write makes the plan use a cookie when
    /// there is one, without making it required: going private still runs
    /// without one, and going public is refused by name instead.
    #[test]
    fn an_audience_the_key_cannot_write_uses_the_cookie_without_requiring_it() {
        let plan = SyncPlan {
            visibility_change: Some(Access::Public),
            visibility_audience: Some(vec![1]),
            ..SyncPlan::default()
        };
        assert!(plan.uses_cookie());
        assert!(!plan.needs_cookie());
        assert!(!SyncPlan {
            visibility_change: Some(Access::Public),
            ..SyncPlan::default()
        }
        .uses_cookie());
    }

    /// The experience's own thumbnails: the new image is uploaded, then the
    /// whole list goes in one PATCH, in the declared order, the dropped one
    /// left out and one the lockfile never knew kept at the end. No cookie.
    #[tokio::test]
    async fn own_thumbnails_are_written_as_one_list() {
        use crate::diff::{ThumbSlot, ThumbUpload, ThumbnailPlan};

        let server = MockServer::start().await;
        let ok = |body: serde_json::Value| ResponseTemplate::new(200).set_body_json(body);
        Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/cloud/v2/universes/{UNIVERSE}"
            )))
            .respond_with(ok(json!({
                "user": "users/5",
                "rootPlace": format!("universes/{UNIVERSE}/places/{PLACE}")
            })))
            .mount(&server)
            .await;
        Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/assets/v1/assets"))
            .respond_with(ok(json!({
                "path": "operations/up", "done": true, "response": { "assetId": "777" }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/assets/v1/assets/{PLACE}"
            )))
            .respond_with(ok(json!({ "previews": [
                { "asset": "assets/10", "altText": "a" },
                { "asset": "assets/20" },
                { "asset": "assets/99" }
            ]})))
            .mount(&server)
            .await;
        Mock::given(wiremock::matchers::method("PATCH"))
            .and(wiremock::matchers::path(format!(
                "/assets/v1/assets/{PLACE}"
            )))
            .respond_with(ok(
                json!({ "path": "operations/p", "done": true, "response": {} }),
            ))
            .expect(1)
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().expect("tempdir");
        let mut lockfile = Lockfile::default();
        lockfile.env_mut("test").media.thumbnails = vec![
            MediaLock {
                hash: "ten".into(),
                image_id: Some(10),
            },
            MediaLock {
                hash: "twenty".into(),
                image_id: Some(20),
            },
        ];
        // Recorded for the own set, as `sync` writes it.
        lockfile.env_mut("test").media.written_for = Some(MediaSet::Own.lock_key());
        let client = RbxClient::new(Some("test-key".into()), None, UNIVERSE, PLACE, false, None)
            .with_base_url(server.uri());

        apply_plan(
            &client,
            &SyncPlan {
                thumbnails: ThumbnailPlan {
                    deletes: vec![20],
                    uploads: vec![ThumbUpload {
                        bytes: vec![1],
                        hash: "new".into(),
                        path: "new.png".into(),
                        slot_index: 0,
                    }],
                    slots: vec![
                        ThumbSlot::NewUpload { hash: "new".into() },
                        ThumbSlot::Keep {
                            hash: "ten".into(),
                            image_id: 10,
                        },
                    ],
                    needs_reorder: false,
                },
                ..SyncPlan::default()
            },
            &Game::default(),
            ApplyTarget {
                env: "test",
                universe_id: UNIVERSE,
                place_id: PLACE,
            },
            &mut lockfile,
            &dir.path().join(LOCKFILE_NAME),
        )
        .await
        .expect("own thumbnails go through the key");

        let requests = server.received_requests().await.unwrap();
        let patch = requests
            .iter()
            .find(|r| r.method.as_str() == "PATCH")
            .expect("one PATCH");
        let body = String::from_utf8_lossy(&patch.body).to_string();
        let sent: serde_json::Value =
            serde_json::from_str(&body[body.find('{').unwrap()..=body.rfind('}').unwrap()])
                .unwrap();
        assert_eq!(
            sent["previews"],
            json!([
                { "asset": "assets/777" },
                { "asset": "assets/10", "altText": "a" },
                { "asset": "assets/99" }
            ])
        );
        let ids: Vec<Option<u64>> = lockfile
            .env_view("test")
            .media
            .thumbnails
            .iter()
            .map(|m| m.image_id)
            .collect();
        assert_eq!(ids, vec![Some(777), Some(10)]);
    }

    /// The owner, with this env's place as the start place unless `root`
    /// says otherwise.
    async fn own_media_universe(server: &MockServer, root: u64) {
        Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/cloud/v2/universes/{UNIVERSE}"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "group": "groups/42",
                "rootPlace": format!("universes/{UNIVERSE}/places/{root}")
            })))
            .mount(server)
            .await;
    }

    /// An upload that answers `id`, expected `times` times.
    async fn image_upload(server: &MockServer, id: &str, times: u64) {
        Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path("/assets/v1/assets"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "path": "operations/up", "done": true, "response": { "assetId": id }
            })))
            .expect(times)
            .mount(server)
            .await;
    }

    fn icon_plan() -> SyncPlan {
        SyncPlan {
            icon: IconPlan::Upload {
                bytes: vec![1],
                hash: "icon-hash".into(),
                path: "icon.png".into(),
            },
            ..SyncPlan::default()
        }
    }

    async fn apply_with_key(
        server: &MockServer,
        plan: &SyncPlan,
        lockfile: &mut Lockfile,
        dir: &tempfile::TempDir,
    ) -> Result<()> {
        let client = RbxClient::new(Some("test-key".into()), None, UNIVERSE, PLACE, false, None)
            .with_base_url(server.uri());
        apply_plan(
            &client,
            plan,
            &Game::default(),
            ApplyTarget {
                env: "test",
                universe_id: UNIVERSE,
                place_id: PLACE,
            },
            lockfile,
            &dir.path().join(LOCKFILE_NAME),
        )
        .await
    }

    /// The icon PATCH fails after the upload. The upload is in the lockfile,
    /// so the next run sets it without uploading the image again: Roblox
    /// cannot delete one.
    #[tokio::test]
    async fn an_icon_whose_set_failed_is_reused_not_uploaded_again() {
        let server = MockServer::start().await;
        own_media_universe(&server, PLACE).await;
        image_upload(&server, "777", 1).await;
        Mock::given(wiremock::matchers::method("PATCH"))
            .and(wiremock::matchers::path(format!(
                "/assets/v1/assets/{PLACE}"
            )))
            .respond_with(ResponseTemplate::new(500).set_body_json(json!({ "message": "boom" })))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(wiremock::matchers::method("PATCH"))
            .and(wiremock::matchers::path(format!(
                "/assets/v1/assets/{PLACE}"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "path": "operations/icon", "done": true, "response": {}
            })))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut lockfile = Lockfile::default();

        apply_with_key(&server, &icon_plan(), &mut lockfile, &dir)
            .await
            .expect_err("the icon PATCH fails the first time");
        let media = lockfile.env_view("test").media;
        assert_eq!(media.icon, None, "the icon is not set");
        assert_eq!(media.uploaded[0].image_id, Some(777), "the upload is kept");

        apply_with_key(&server, &icon_plan(), &mut lockfile, &dir)
            .await
            .expect("the retry sets the image already uploaded");
        let media = lockfile.env_view("test").media;
        assert_eq!(media.icon.and_then(|m| m.image_id), Some(777));
        assert!(media.uploaded.is_empty(), "attached, so no longer pending");
        // `expect(1)` on the upload checks there was no second one.
    }

    /// A PATCH of the icon that answers a finished operation, expected once.
    async fn icon_patch(server: &MockServer) {
        Mock::given(wiremock::matchers::method("PATCH"))
            .and(wiremock::matchers::path(format!(
                "/assets/v1/assets/{PLACE}"
            )))
            .and(wiremock::matchers::query_param("updateMask", "icon"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "path": "operations/icon", "done": true, "response": {}
            })))
            .expect(1)
            .mount(server)
            .await;
    }

    /// The JSON `request` part of the icon PATCH the server received.
    async fn patched_icon(server: &MockServer) -> serde_json::Value {
        let requests = server.received_requests().await.expect("recorded");
        let patch = requests
            .iter()
            .find(|r| r.method.as_str() == "PATCH")
            .expect("an icon PATCH");
        let body = String::from_utf8_lossy(&patch.body).to_string();
        let start = body.find('{').expect("a JSON part");
        let end = body.rfind('}').expect("a JSON part");
        serde_json::from_str(&body[start..=end]).expect("JSON")
    }

    fn recorded_icon(image_id: u64) -> Lockfile {
        let mut lockfile = Lockfile::default();
        let media = &mut lockfile.env_mut("test").media;
        media.written_for = Some(MediaSet::Own.lock_key());
        media.icon = Some(MediaLock {
            hash: "icon-hash".into(),
            image_id: Some(image_id),
        });
        lockfile
    }

    /// The recorded image goes back on the place, and nothing is uploaded.
    #[tokio::test]
    async fn a_restored_icon_is_set_without_an_upload() {
        let server = MockServer::start().await;
        own_media_universe(&server, PLACE).await;
        image_upload(&server, "777", 0).await;
        icon_patch(&server).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut lockfile = recorded_icon(777);
        let plan = SyncPlan {
            icon: IconPlan::Restore { image_id: 777 },
            ..SyncPlan::default()
        };

        apply_with_key(&server, &plan, &mut lockfile, &dir)
            .await
            .expect("restored");

        let sent = patched_icon(&server).await;
        assert_eq!(sent["icon"], json!("assets/777"));
        assert_eq!(
            lockfile
                .env_view("test")
                .media
                .icon
                .and_then(|m| m.image_id),
            Some(777)
        );
    }

    /// `icon = false`: the icon is taken off, and the lockfile forgets it.
    #[tokio::test]
    async fn a_removed_icon_is_cleared_and_forgotten() {
        let server = MockServer::start().await;
        own_media_universe(&server, PLACE).await;
        icon_patch(&server).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut lockfile = recorded_icon(777);
        let plan = SyncPlan {
            icon: IconPlan::Remove,
            ..SyncPlan::default()
        };

        apply_with_key(&server, &plan, &mut lockfile, &dir)
            .await
            .expect("removed");

        let sent = patched_icon(&server).await;
        assert_eq!(sent["icon"], json!(""));
        assert_eq!(lockfile.env_view("test").media.icon, None);
    }

    /// Own media written to a place that is not the start place would never
    /// show; refused before any upload.
    #[tokio::test]
    async fn own_media_on_another_place_is_refused_before_uploading() {
        let server = MockServer::start().await;
        own_media_universe(&server, 555).await;
        image_upload(&server, "777", 0).await;
        let dir = tempfile::tempdir().expect("tempdir");

        let error = apply_with_key(&server, &icon_plan(), &mut Lockfile::default(), &dir)
            .await
            .expect_err("not the start place");
        assert!(error.to_string().contains("not the start place"), "{error}");
    }

    fn one_new_thumbnail() -> SyncPlan {
        use crate::diff::{ThumbSlot, ThumbUpload, ThumbnailPlan};
        SyncPlan {
            thumbnails: ThumbnailPlan {
                deletes: vec![],
                uploads: vec![ThumbUpload {
                    bytes: vec![1],
                    hash: "new".into(),
                    path: "new.png".into(),
                    slot_index: 0,
                }],
                slots: vec![ThumbSlot::NewUpload { hash: "new".into() }],
                needs_reorder: false,
            },
            ..SyncPlan::default()
        }
    }

    /// The list is read before any upload, so a key without `asset:read`
    /// stops the run before an image that cannot be deleted exists.
    #[tokio::test]
    async fn a_refused_thumbnail_read_stops_before_uploading() {
        let server = MockServer::start().await;
        own_media_universe(&server, PLACE).await;
        image_upload(&server, "777", 0).await;
        Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/assets/v1/assets/{PLACE}"
            )))
            .respond_with(ResponseTemplate::new(403).set_body_json(json!({ "message": "no" })))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().expect("tempdir");

        let error = apply_with_key(
            &server,
            &one_new_thumbnail(),
            &mut Lockfile::default(),
            &dir,
        )
        .await
        .expect_err("the read is refused");
        assert!(format!("{error:#}").contains("asset:read"), "{error:#}");
    }

    /// An earlier run uploaded the image and its previews PATCH landed, but the
    /// run failed before recording it. The image is in `uploaded`, and on the
    /// place: it is reused, not uploaded again, and not kept a second time as
    /// an unknown thumbnail.
    #[tokio::test]
    async fn an_upload_already_attached_is_neither_reuploaded_nor_doubled() {
        let server = MockServer::start().await;
        own_media_universe(&server, PLACE).await;
        image_upload(&server, "777", 0).await;
        Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/assets/v1/assets/{PLACE}"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "previews": [{ "asset": "assets/777" }]
            })))
            .mount(&server)
            .await;
        Mock::given(wiremock::matchers::method("PATCH"))
            .and(wiremock::matchers::path(format!(
                "/assets/v1/assets/{PLACE}"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "path": "operations/p", "done": true, "response": {}
            })))
            .expect(0)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut lockfile = Lockfile::default();
        lockfile.env_mut("test").media.written_for = Some(MediaSet::Own.lock_key());
        lockfile.env_mut("test").media.uploaded = vec![MediaLock {
            hash: "new".into(),
            image_id: Some(777),
        }];

        apply_with_key(&server, &one_new_thumbnail(), &mut lockfile, &dir)
            .await
            .expect("the list is already right");

        let media = lockfile.env_view("test").media;
        assert_eq!(media.thumbnails[0].image_id, Some(777));
        assert!(media.uploaded.is_empty());
    }

    #[test]
    fn own_media_on_another_place_is_refused_at_plan_time() {
        let universe: crate::api::models::Universe = serde_json::from_value(json!({
            "rootPlace": format!("universes/{UNIVERSE}/places/555")
        }))
        .unwrap();
        let error = check_start_place(&universe, UNIVERSE, PLACE).unwrap_err();
        assert!(error.to_string().contains("Nothing was written"), "{error}");
        assert!(check_start_place(&universe, UNIVERSE, 555).is_ok());
    }

    /// Unknown thumbnails are kept, so they count: ten of them plus one
    /// declared would not fit, and nothing is uploaded.
    #[tokio::test]
    async fn a_list_that_would_not_fit_is_refused_before_uploading() {
        let server = MockServer::start().await;
        own_media_universe(&server, PLACE).await;
        image_upload(&server, "777", 0).await;
        let unknown: Vec<serde_json::Value> = (900..910)
            .map(|id| json!({ "asset": format!("assets/{id}") }))
            .collect();
        Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/assets/v1/assets/{PLACE}"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "previews": unknown })))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().expect("tempdir");

        let error = apply_with_key(
            &server,
            &one_new_thumbnail(),
            &mut Lockfile::default(),
            &dir,
        )
        .await
        .expect_err("eleven would not fit");
        let text = error.to_string();
        assert!(
            text.contains("assets/900"),
            "names the untracked ones: {text}"
        );
        assert!(text.contains("Nothing was uploaded"), "{text}");
    }

    /// The key switch goes through with no cookie at all, and never asks
    /// about a session it does not use.
    #[tokio::test]
    async fn going_public_needs_no_cookie() {
        let server = MockServer::start().await;
        state_reads(&server, true, &[4]).await;
        accept_everything(&server).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut lockfile = Lockfile::default();
        let client = RbxClient::new(Some("test-key".into()), None, UNIVERSE, PLACE, false, None)
            .with_base_url(server.uri())
            .with_legacy_base_url(server.uri())
            .with_users_base_url("http://127.0.0.1:1");

        apply_plan(
            &client,
            &SyncPlan {
                visibility_change: Some(Access::Public),
                ..SyncPlan::default()
            },
            &Game::default(),
            ApplyTarget {
                env: "test",
                universe_id: UNIVERSE,
                place_id: PLACE,
            },
            &mut lockfile,
            &dir.path().join(LOCKFILE_NAME),
        )
        .await
        .expect("public goes through the key");

        assert_eq!(
            lockfile.env_view("test").game.access(),
            Some(Access::Public)
        );
    }

    const CONFIG: &str = "/v2/universes/111/configuration";

    fn limited(audience: &[Audience]) -> Access {
        Access::Limited(audience.iter().copied().collect())
    }

    /// The `audiences` bodies sent, in order.
    async fn audiences_sent(server: &MockServer) -> Vec<serde_json::Value> {
        server
            .received_requests()
            .await
            .expect("the mock server records requests")
            .iter()
            .filter(|r| r.url.path() == CONFIG)
            .filter_map(|r| serde_json::from_slice::<serde_json::Value>(&r.body).ok())
            .filter_map(|b| b.get("audiences").cloned())
            .collect()
    }

    /// Toward an active setting the audience is written *before* the
    /// activate, as Creator Hub does. The other order would make a private
    /// universe public for one round trip on its way to Limited ⟩ Friends.
    #[tokio::test]
    async fn the_audience_is_narrowed_before_the_universe_is_activated() {
        let server = MockServer::start().await;
        accept_everything(&server).await;

        let paths = apply(
            &SyncPlan {
                visibility_change: Some(limited(&[Audience::Friends])),
                universe_patch: universe_patch(),
                ..SyncPlan::default()
            },
            &server,
        )
        .await;

        assert!(
            position(&paths, CONFIG) < position(&paths, "/activate")
                && position(&paths, "/activate") < position(&paths, "/cloud/v2/universes"),
            "audience, then activate, then the rest; got {paths:?}"
        );
        assert_eq!(audiences_sent(&server).await, vec![json!([3])]);
    }

    /// Limited ⟩ Playtesters is inactive: it goes last, deactivates, and
    /// sends the bare subset. Roblox adds the editors itself.
    #[tokio::test]
    async fn limited_to_playtesters_deactivates_last() {
        let server = MockServer::start().await;
        accept_everything(&server).await;

        let paths = apply(
            &SyncPlan {
                visibility_change: Some(limited(&[Audience::Playtesters])),
                universe_patch: universe_patch(),
                ..SyncPlan::default()
            },
            &server,
        )
        .await;

        assert!(
            position(&paths, "/cloud/v2/universes") < position(&paths, "/deactivate"),
            "got {paths:?}"
        );
        assert!(!paths.iter().any(|p| p.ends_with("/activate")), "{paths:?}");
        assert_eq!(audiences_sent(&server).await, vec![json!([2])]);
    }

    /// What the lockfile records has to be what `build_plan` compares
    /// against, or the next `check` reports the change again.
    #[tokio::test]
    async fn the_lockfile_records_the_audience_applied() {
        let server = MockServer::start().await;
        accept_everything(&server).await;
        let access = limited(&[Audience::Playtesters, Audience::Friends]);
        let session = session_service(200).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut lockfile = Lockfile::default();

        apply_plan(
            &client(&server, &session, &format!("live-{}", server.uri())),
            &SyncPlan {
                visibility_change: Some(access.clone()),
                ..SyncPlan::default()
            },
            &Game::default(),
            ApplyTarget {
                env: "test",
                universe_id: UNIVERSE,
                place_id: PLACE,
            },
            &mut lockfile,
            &dir.path().join(LOCKFILE_NAME),
        )
        .await
        .expect("apply_plan");

        assert_eq!(lockfile.env_view("test").game.access(), Some(access));
        assert_eq!(audiences_sent(&server).await, vec![json!([2, 3])]);
    }

    /// No visibility change means neither endpoint is touched. Sending one
    /// anyway would be a write to a live universe that nothing asked for.
    #[tokio::test]
    async fn no_visibility_change_touches_neither_endpoint() {
        let server = MockServer::start().await;
        accept_everything(&server).await;

        let plan = SyncPlan {
            universe_patch: universe_patch(),
            ..SyncPlan::default()
        };

        let paths = apply(&plan, &server).await;

        assert!(
            !paths
                .iter()
                .any(|p| p.contains("/activate") || p.contains("/deactivate")),
            "got {paths:?}"
        );
    }

    /// #63, the case the issue is about.
    ///
    /// A plan with both halves (an Open Cloud universe patch and the
    /// cookie-only legacy patch, visibility and beta mode) against a session
    /// Roblox refuses. Before the check existed this landed the Open Cloud half
    /// and then failed on the first legacy call, leaving a live universe
    /// half-updated until somebody re-ran with a fresh cookie.
    ///
    /// What is asserted is not "it fails" but "nothing was sent": the mock
    /// recording every write endpoint must have received no request at all, and
    /// the lockfile must not exist, because a lockfile written for changes that
    /// never landed is the other half of the same bug.
    #[tokio::test]
    async fn a_dead_cookie_applies_neither_half_of_a_sync() {
        let server = MockServer::start().await;
        accept_everything(&server).await;
        let session = session_service(401).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let lockfile_path = dir.path().join(LOCKFILE_NAME);
        let mut lockfile = Lockfile::default();

        let plan = SyncPlan {
            universe_patch: universe_patch(),
            place_legacy_patch: Some(crate::diff::PlaceLegacyPatch {
                body: json!({ "allowCopying": true }),
                descriptions: vec!["allow_copying".into()],
            }),
            visibility_change: Some(Access::Public),
            beta_mode_change: Some(true),
            ..SyncPlan::default()
        };

        let error = apply_plan(
            &client(&server, &session, "dead-cookie"),
            &plan,
            &Game::default(),
            ApplyTarget {
                env: "test",
                universe_id: UNIVERSE,
                place_id: PLACE,
            },
            &mut lockfile,
            &lockfile_path,
        )
        .await
        .expect_err("an expired session must stop the apply");

        let message = error.to_string();
        assert!(message.contains("expired"), "got {message}");
        assert!(message.contains("RBX_COOKIE"), "got {message}");

        assert!(
            paths_in_order(&server).await.is_empty(),
            "nothing may be applied on a refused session, got {:?}",
            paths_in_order(&server).await
        );
        assert!(
            !lockfile_path.exists(),
            "the lockfile must not record work that never happened"
        );
    }

    /// The mirror: a plan with no cookie-only field is pure Open Cloud, so it
    /// must not spend a round trip proving a session it does not use. This is
    /// the "only where it writes with the cookie" rule, asserted where it is
    /// cheapest to break.
    #[tokio::test]
    async fn an_open_cloud_only_plan_never_asks_about_the_session() {
        let server = MockServer::start().await;
        accept_everything(&server).await;
        let session = session_service(401).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut lockfile = Lockfile::default();

        apply_plan(
            &client(&server, &session, "unused-cookie"),
            &SyncPlan {
                universe_patch: universe_patch(),
                ..SyncPlan::default()
            },
            &Game::default(),
            ApplyTarget {
                env: "test",
                universe_id: UNIVERSE,
                place_id: PLACE,
            },
            &mut lockfile,
            &dir.path().join(LOCKFILE_NAME),
        )
        .await
        .expect("an Open Cloud plan does not depend on the cookie");

        assert!(
            session.received_requests().await.unwrap().is_empty(),
            "a plan that writes nothing with the cookie must not check it"
        );
    }

    /// A session check that could not run is not a refusal. Roblox being
    /// unreachable is a fault the writes themselves will report; turning it
    /// into "your session expired" sends somebody to re-authenticate a session
    /// nobody has shown to be dead.
    #[tokio::test]
    async fn an_unreachable_session_service_does_not_stop_the_apply() {
        let server = MockServer::start().await;
        accept_everything(&server).await;
        let dir = tempfile::tempdir().expect("tempdir");
        let mut lockfile = Lockfile::default();

        let client = RbxClient::new(
            Some("test-key".into()),
            Some("offline-cookie".into()),
            UNIVERSE,
            PLACE,
            false,
            None,
        )
        .with_base_url(server.uri())
        .with_legacy_base_url(server.uri())
        .with_users_base_url("http://127.0.0.1:1");

        apply_plan(
            &client,
            &SyncPlan {
                visibility_change: Some(limited(&[Audience::Friends])),
                universe_patch: universe_patch(),
                ..SyncPlan::default()
            },
            &Game::default(),
            ApplyTarget {
                env: "test",
                universe_id: UNIVERSE,
                place_id: PLACE,
            },
            &mut lockfile,
            &dir.path().join(LOCKFILE_NAME),
        )
        .await
        .expect("an unanswered check is not a refused session");

        assert!(
            !paths_in_order(&server).await.is_empty(),
            "the apply must have gone ahead"
        );
    }
}

/// Say what Roblox did with the avatar document, if it was sent one.
///
/// Printed after the write rather than gating it: by the time there is an echo
/// to read, the write has landed. See `crate::engine_echo` for why a
/// difference is a warning and not an error.
fn report_engine_echo(patch: &crate::diff::UniverseLegacyPatch, response: &str) {
    let Some(sent) = patch
        .body
        .get("engineAvatarSettings")
        .and_then(|v| v.as_str())
    else {
        return;
    };
    let Some(echo) = crate::engine_echo::compare(sent, response) else {
        // Measured against a live universe on 2026-08-17: this is what actually
        // happens. The specification says the PATCH answers with
        // `UniverseSettingsResponseV2`, `engineAvatarSettings` included; the
        // endpoint returned nothing usable, and a deliberately misspelled key
        // went unreported.
        //
        // So the check says it could not run, rather than saying nothing and
        // leaving a reader to assume the document was verified. The byte count
        // is the diagnosis: `0 bytes` means an empty response, anything else
        // means a body that does not carry the field, and the two want
        // different fixes.
        println!(
            "{}",
            format!(
                "    Roblox returned no avatar echo to check against ({} bytes); \
                 misspelled keys cannot be reported.",
                response.len()
            )
            .dimmed()
        );
        return;
    };

    if !echo.dropped.is_empty() {
        println!(
            "  {} Roblox did not keep {} avatar key{}, {} not applied:",
            "!".yellow(),
            echo.dropped.len(),
            if echo.dropped.len() == 1 { "" } else { "s" },
            if echo.dropped.len() == 1 {
                "it was"
            } else {
                "they were"
            },
        );
        for key in &echo.dropped {
            println!("      {}", key.yellow());
        }
        println!(
            "{}",
            "    A misspelling is the usual cause. The rest of the document applied.".dimmed()
        );
    }

    if !echo.added.is_empty() {
        // Lower volume than a drop, and on purpose: Roblox completing a partial
        // document is the normal case, and the only reason to mention it is
        // that it is how somebody learns the full shape without guessing.
        println!(
            "{}",
            format!(
                "    Roblox filled in {} default{}: {}",
                echo.added.len(),
                if echo.added.len() == 1 { "" } else { "s" },
                echo.added.join(", ")
            )
            .dimmed()
        );
    }
}
