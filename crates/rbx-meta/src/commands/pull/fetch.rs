//! One env's read: everything Roblox is asked for, and the shape it comes back in.

use std::collections::BTreeSet;

use anyhow::{Context, Result};
use colored::Colorize;

use crate::api::legacy::UniverseConfigLegacy;
use crate::api::models::{ApiSocialLink, Place, Universe};
use crate::api::RbxClient;

use crate::config::{
    Access, AnimationType, Audience, AvatarType, CollisionType, Config, EnvOverlay, Game, Genre,
    JointPositioningType, PaidAccess, PrivateServer, ServerFill, SocialLink, SocialLinks,
    Visibility,
};
use crate::ctx::MetaCtx;
use crate::lockfile::Lockfile;

use super::{differential::*, write::*};

pub(super) async fn fetch_env(
    ctx: &MetaCtx<'_>,
    config: &mut Config,
    lockfile: &Lockfile,
    env_name: &str,
    universe_id: u64,
    place_id: u64,
) -> Result<(RbxClient, ConfirmedReads, ExactReads)> {
    // The place half of the guard `sync` applies. The differential pull
    // compares remote against this section, so a section describing a
    // different place makes it write overlays for what are really two
    // different places. `Repoint::Universe` because re-pointing an env at a
    // new universe and pulling is how you adopt it.
    crate::commands::ensure_not_repointed(
        env_name,
        &lockfile.env_view(env_name),
        universe_id,
        place_id,
        crate::commands::Repoint::Universe,
    )?;

    let cookie = ctx.resolve_cookie();
    let client = RbxClient::new(
        ctx.api_key(),
        cookie,
        universe_id,
        place_id,
        config.media.bleed,
        config.media.language_code.clone(),
    );

    // -----------------------------------------------------------------------
    // Fetch remote
    // -----------------------------------------------------------------------
    println!(
        "Pulling env '{}' (universe {} / place {})...",
        env_name.cyan(),
        universe_id,
        place_id
    );
    let remote = read_remote(&client).await?;
    if !client.has_cookie() {
        eprintln!(
            "note: no cookie, so the cookie-only fields are left as they are. See \
             docs/meta-config.md#cookie-only-fields."
        );
    }

    // Everything that came from an endpoint allowed to fail, gathered before
    // the differential apply mutates the config. `reconcile_lock` needs the
    // *confirmed* values, and after `diff_apply_opt` has run the config no
    // longer distinguishes what was read from what was already written.
    let confirmed = remote.confirmed();
    let exact = remote.exact();
    let universe = &remote.universe;
    let universe_config = &remote.universe_config;
    let (remote_visibility, remote_audience) = remote.visibility_and_audience();
    let remote_allow_copying = remote.allow_copying;
    let remote_server_fill = remote.server_fill.clone();
    let remote_studio_access = universe_config.studio_access_to_apis_allowed;
    let remote_mesh_and_image_apis = universe_config.mesh_and_image_apis_allowed;
    let remote_beta_mode = remote.beta_mode;

    // -----------------------------------------------------------------------
    // Differential apply on the in-memory config
    // -----------------------------------------------------------------------
    let mut changes: Vec<String> = Vec::new();
    let overlay = config.envs.entry(env_name.to_string()).or_default();

    // Scalars
    diff_apply_opt(
        &mut config.game.name,
        &mut overlay.name,
        remote.name(),
        "name",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.description,
        &mut overlay.description,
        remote.description(),
        "description",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.server_size,
        &mut overlay.server_size,
        remote.place.server_size,
        "server_size",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.voice_chat,
        &mut overlay.voice_chat,
        universe.voice_chat_enabled,
        "voice_chat",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.allow_copying,
        &mut overlay.allow_copying,
        remote_allow_copying,
        "allow_copying",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.visibility,
        &mut overlay.visibility,
        remote_visibility,
        "visibility",
        &mut changes,
    );
    place_audience(
        &mut config.game,
        overlay,
        remote_visibility,
        remote_audience,
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.studio_access_to_apis_allowed,
        &mut overlay.studio_access_to_apis_allowed,
        remote_studio_access,
        "studio_access_to_apis_allowed",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.mesh_and_image_apis_allowed,
        &mut overlay.mesh_and_image_apis_allowed,
        remote_mesh_and_image_apis,
        "mesh_and_image_apis_allowed",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.beta_mode,
        &mut overlay.beta_mode,
        remote_beta_mode,
        "beta_mode",
        &mut changes,
    );

    // Avatar, genre and paid access come from the same v1 configuration read.
    //
    // Not `permissions`, and not the avatar scales: Roblox returns neither
    // from any GET, so there is nothing to adopt and inventing a value would
    // put a claim in the config that was never checked against the
    // experience. See `api::legacy::UniverseConfigLegacy`.
    diff_apply_opt(
        &mut config.game.avatar.kind,
        &mut overlay.avatar.kind,
        universe_config
            .universe_avatar_type
            .as_ref()
            .and_then(|v| v.resolve(AvatarType::from_legacy, AvatarType::from_api_name)),
        "avatar.type",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.avatar.animation,
        &mut overlay.avatar.animation,
        universe_config
            .universe_animation_type
            .as_ref()
            .and_then(|v| v.resolve(AnimationType::from_legacy, AnimationType::from_api_name)),
        "avatar.animation",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.avatar.collision,
        &mut overlay.avatar.collision,
        universe_config
            .universe_collision_type
            .as_ref()
            .and_then(|v| v.resolve(CollisionType::from_legacy, CollisionType::from_api_name)),
        "avatar.collision",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.avatar.joint_positioning,
        &mut overlay.avatar.joint_positioning,
        universe_config
            .universe_joint_positioning_type
            .as_ref()
            .and_then(|v| {
                v.resolve(
                    JointPositioningType::from_legacy,
                    JointPositioningType::from_api_name,
                )
            }),
        "avatar.joint_positioning",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.genre,
        &mut overlay.genre,
        universe_config
            .genre
            .as_ref()
            .and_then(|v| v.resolve(Genre::from_legacy, Genre::from_api_name)),
        "genre",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.paid_access,
        &mut overlay.paid_access,
        match universe_config.is_for_sale {
            Some(true) => universe_config
                .price
                .map(|price| PaidAccess::Paid { price }),
            Some(false) => Some(PaidAccess::Free),
            None => None,
        },
        "paid_access",
        &mut changes,
    );

    // private_server (atomic). Absent on Roblox means there are none, which is
    // a value to bring in like any other, where the file can say it.
    let mut still_declared: Vec<String> = Vec::new();
    match remote.private_server() {
        Some(live) => diff_apply_opt(
            &mut config.game.private_server,
            &mut overlay.private_server,
            Some(live),
            "private_server",
            &mut changes,
        ),
        None => {
            if !diff_apply_absent(
                &config.game.private_server,
                &mut overlay.private_server,
                "private_server",
                &mut changes,
            ) {
                still_declared.push("private_server".to_string());
            }
        }
    }

    // server_fill (atomic)
    diff_apply_opt(
        &mut config.game.server_fill,
        &mut overlay.server_fill,
        remote_server_fill,
        "server_fill",
        &mut changes,
    );

    // devices (per-field)
    diff_apply_opt(
        &mut config.game.devices.desktop,
        &mut overlay.devices.desktop,
        universe.desktop_enabled,
        "devices.desktop",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.devices.mobile,
        &mut overlay.devices.mobile,
        universe.mobile_enabled,
        "devices.mobile",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.devices.tablet,
        &mut overlay.devices.tablet,
        universe.tablet_enabled,
        "devices.tablet",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.devices.console,
        &mut overlay.devices.console,
        universe.console_enabled,
        "devices.console",
        &mut changes,
    );
    diff_apply_opt(
        &mut config.game.devices.vr,
        &mut overlay.devices.vr,
        universe.vr_enabled,
        "devices.vr",
        &mut changes,
    );

    // social links (per platform, atomic)
    let base_links = &mut config.game.social_links;
    let env_links = &mut overlay.social_links;
    for (base, overlay, live, platform) in [
        (
            &mut base_links.facebook,
            &mut env_links.facebook,
            &exact.social_links.facebook,
            "facebook",
        ),
        (
            &mut base_links.twitter,
            &mut env_links.twitter,
            &exact.social_links.twitter,
            "twitter",
        ),
        (
            &mut base_links.youtube,
            &mut env_links.youtube,
            &exact.social_links.youtube,
            "youtube",
        ),
        (
            &mut base_links.twitch,
            &mut env_links.twitch,
            &exact.social_links.twitch,
            "twitch",
        ),
        (
            &mut base_links.discord,
            &mut env_links.discord,
            &exact.social_links.discord,
            "discord",
        ),
        (
            &mut base_links.roblox_group,
            &mut env_links.roblox_group,
            &exact.social_links.roblox_group,
            "roblox_group",
        ),
        (
            &mut base_links.guilded,
            &mut env_links.guilded,
            &exact.social_links.guilded,
            "guilded",
        ),
    ] {
        if !diff_apply_social(base, overlay, live.clone(), platform, &mut changes) {
            still_declared.push(format!("social_links.{platform}"));
        }
    }

    // Print scalar diff
    if changes.is_empty() {
        println!("\n{}", "✓ Scalar fields already match remote.".green());
    } else {
        println!("\n{}", "Config updates:".bold());
        for c in &changes {
            println!("  • {}", c);
        }
    }

    if !still_declared.is_empty() {
        eprintln!("{}", still_declared_warning(env_name, &still_declared));
    }

    Ok((client, confirmed, exact))
}

/// What `pull` says of a setting Roblox does not have and the file keeps.
///
/// Said because nothing else will: the file is unchanged, so the next `sync`
/// plans the setting as a write, which is the opposite of what somebody
/// pulling after removing it on the Creator Hub expects.
fn still_declared_warning(env: &str, settings: &[String]) -> String {
    let it = if settings.len() == 1 { "it" } else { "them" };
    format!(
        "warning: env '{env}' has no {} on Roblox, and [game] declares {it} for every env. An \
         env cannot unset a key, so rbxmeta.toml is left as it is and the next sync sets {it} \
         again. To keep {it} off Roblox, remove {it} from [game].",
        settings.join(", "),
    )
}

/// Everything one env's read got back from Roblox, before anything local is
/// touched.
///
/// Shared by `pull`, which folds it into the config, and by the live check,
/// which compares it with the lockfile: one read, one set of conversions, so
/// the two cannot disagree about what Roblox said.
///
/// `None` throughout means "not confirmed": the call failed, needed a cookie
/// that was not given, or answered with a value this build does not know.
pub(crate) struct RemoteRead {
    pub universe: Universe,
    pub place: Place,
    pub server_fill: Option<ServerFill>,
    pub allow_copying: Option<bool>,
    pub universe_config: UniverseConfigLegacy,
    pub beta_mode: Option<bool>,
    pub access: Option<Access>,
    /// The raw `audiences` list `access` was read from. `sync` uses it to
    /// tell whether public or private needs an audience the key cannot write.
    pub audiences: Option<Vec<u8>>,
}

impl RemoteRead {
    pub(crate) fn visibility_and_audience(
        &self,
    ) -> (Option<Visibility>, Option<BTreeSet<Audience>>) {
        match self.access.clone() {
            Some(access) => {
                let (v, a) = access.into_parts();
                (Some(v), a)
            }
            None => (None, None),
        }
    }

    pub(crate) fn name(&self) -> Option<String> {
        self.place
            .display_name
            .clone()
            .or(self.universe.display_name.clone())
    }

    pub(crate) fn description(&self) -> Option<String> {
        self.place
            .description
            .clone()
            .or(self.universe.description.clone())
    }

    pub(crate) fn private_server(&self) -> Option<PrivateServer> {
        self.universe
            .private_server_price_robux
            .map(|price| PrivateServer { price })
    }

    /// The two settings whose absence is a value, as the universe read
    /// returned them.
    pub(crate) fn exact(&self) -> ExactReads {
        let universe = &self.universe;
        let link = |link: &Option<ApiSocialLink>| link.as_ref().map(to_social);
        ExactReads {
            private_server: self.private_server(),
            social_links: SocialLinks {
                facebook: link(&universe.facebook_social_link),
                twitter: link(&universe.twitter_social_link),
                youtube: link(&universe.youtube_social_link),
                twitch: link(&universe.twitch_social_link),
                discord: link(&universe.discord_social_link),
                roblox_group: link(&universe.roblox_group_social_link),
                guilded: link(&universe.guilded_social_link),
            },
        }
    }

    /// What the reads allowed to fail confirmed, in the shape
    /// `reconcile_lock` takes.
    pub(crate) fn confirmed(&self) -> ConfirmedReads {
        let universe_config = &self.universe_config;
        ConfirmedReads {
            access: self.access.clone(),
            allow_copying: self.allow_copying,
            server_fill: self.server_fill.clone(),
            studio_access_to_apis_allowed: universe_config.studio_access_to_apis_allowed,
            mesh_and_image_apis_allowed: universe_config.mesh_and_image_apis_allowed,
            beta_mode: self.beta_mode,
            genre: universe_config
                .genre
                .as_ref()
                .and_then(|v| v.resolve(Genre::from_legacy, Genre::from_api_name)),
            paid_access: match universe_config.is_for_sale {
                Some(true) => universe_config
                    .price
                    .map(|price| PaidAccess::Paid { price }),
                Some(false) => Some(PaidAccess::Free),
                None => None,
            },
            avatar_kind: universe_config
                .universe_avatar_type
                .as_ref()
                .and_then(|v| v.resolve(AvatarType::from_legacy, AvatarType::from_api_name)),
            avatar_animation: universe_config
                .universe_animation_type
                .as_ref()
                .and_then(|v| v.resolve(AnimationType::from_legacy, AnimationType::from_api_name)),
            avatar_collision: universe_config
                .universe_collision_type
                .as_ref()
                .and_then(|v| v.resolve(CollisionType::from_legacy, CollisionType::from_api_name)),
            avatar_joint_positioning: universe_config
                .universe_joint_positioning_type
                .as_ref()
                .and_then(|v| {
                    v.resolve(
                        JointPositioningType::from_legacy,
                        JointPositioningType::from_api_name,
                    )
                }),
        }
    }
}

/// Read one env from Roblox. Writes nothing; warns on stderr for each read
/// it had to skip.
pub(crate) async fn read_remote(client: &RbxClient) -> Result<RemoteRead> {
    // No scope hint on these two: Roblox does not check `universe:read` or
    // `universe.place:read` here (measured on 2026-11-10, a key holding
    // neither reads both), so a refusal has another cause, and naming a scope
    // would send the reader after the wrong one.
    let universe = client
        .get_universe()
        .await
        .context("reading the universe")?;
    let place = client.get_place().await.context("reading the place")?;

    let (server_fill, allow_copying) = if client.has_cookie() {
        match client.get_place_legacy().await {
            Ok(legacy) => (
                ServerFill::from_legacy(
                    legacy.social_slot_type.as_deref(),
                    legacy.custom_social_slots_count,
                ),
                legacy.copying_allowed,
            ),
            Err(e) => {
                eprintln!(
                    "warning: legacy place fetch failed ({}). Skipping cookie-only place fields.",
                    e
                );
                (None, None)
            }
        }
    } else {
        (None, None)
    };

    // One read, several fields. `permissions` and the avatar scale tables are
    // deliberately absent from it: Roblox exposes no GET that returns them,
    // so they are write-only and `pull` leaves whatever the config says.
    // A failure warns and yields an empty configuration, which is exactly the
    // right shape: every field then resolves to `None`, meaning "not
    // confirmed", and `reconcile_lock` keeps the previous lock entry rather
    // than recording what the config asked for. No separate flag is needed:
    // the absence *is* the signal, and it covers a value Roblox sent that this
    // build does not recognise just as well as a call that never happened.
    // Cookie-only like the two reads around it, so skipped the same way
    // without one: attempted, it failed on every keyless run with a warning
    // that said nothing the caller does not already know.
    let universe_config = if client.has_cookie() {
        match client.get_universe_config_legacy().await {
            Ok(cfg) => cfg,
            Err(e) => {
                eprintln!(
                    "warning: universe config fetch failed ({}). Skipping the cookie-only universe fields.",
                    e
                );
                Default::default()
            }
        }
    } else {
        Default::default()
    };

    // `None` on failure, not the lockfile's value.
    //
    // Feeding the lock back in here looked like a graceful fallback and was
    // not: `diff_apply_opt` writes whatever it is given into the *config* and
    // lists it under "Config updates", so a user who edited `beta_mode` and
    // pulled while this endpoint was down had their edit silently replaced by
    // the old value and reported as something Roblox had said. `None` means
    // "not confirmed", `diff_apply_opt` then leaves the config alone, and
    // `reconcile_lock` carries the previous value into the lock where it
    // belongs.
    let beta_mode = if client.has_cookie() {
        match client.get_beta_mode().await {
            Ok(v) => v,
            Err(e) => {
                eprintln!(
                    "warning: experience-releases fetch failed ({}). Skipping beta_mode.",
                    e
                );
                None
            }
        }
    } else {
        None
    };

    // From the develop host and not from Open Cloud's `visibility`, which has
    // no word for "limited" and reports a Limited ⟩ Playtesters universe as
    // PRIVATE. Anonymous, so this works without a cookie. See `Access`.
    let (access, audiences) = match client.get_universe_state().await {
        Ok(state) => (state.access, Some(state.audiences)),
        Err(e) => {
            eprintln!(
                "warning: audience fetch failed ({}). Skipping visibility.",
                e
            );
            (None, None)
        }
    };

    Ok(RemoteRead {
        universe,
        place,
        server_fill,
        allow_copying,
        universe_config,
        beta_mode,
        access,
        audiences,
    })
}

/// Put `audience` in the layer that holds this env's `visibility`, after the
/// differential pass has decided where `visibility` goes.
///
/// Not a plain `diff_apply_opt`: `audience` is only valid in a layer whose
/// visibility is limited (`Config::validate_audience`), and the generic rule
/// would break that. A base `public` with a limited env would see the audience
/// promoted into `[game]`, beside `public`, and the next `sync` would refuse
/// the file this pull just wrote.
pub(super) fn place_audience(
    base: &mut Game,
    overlay: &mut EnvOverlay,
    remote_visibility: Option<Visibility>,
    remote_audience: Option<BTreeSet<Audience>>,
    changes: &mut Vec<String>,
) {
    let Some(remote_visibility) = remote_visibility else {
        return;
    };
    match remote_audience {
        // The env's own visibility differs from the base, so the audience
        // belongs beside it, whatever the base says.
        Some(remote) if overlay.visibility.is_some() => {
            if overlay.audience.as_ref() != Some(&remote) {
                changes.push(format!("audience: override ← {}", toml_spelling(&remote)));
                overlay.audience = Some(remote);
            }
        }
        // The base is limited too: the usual base-or-override rule.
        Some(remote) => {
            diff_apply_opt(
                &mut base.audience,
                &mut overlay.audience,
                Some(remote),
                "audience",
                changes,
            );
        }
        // Not limited: an audience this env would declare is now invalid.
        None => {
            debug_assert_ne!(remote_visibility, Visibility::Limited);
            if overlay.audience.take().is_some() {
                changes.push("audience: cleared override (not limited)".to_string());
            }
            if base.visibility == Some(remote_visibility) && base.audience.take().is_some() {
                changes.push("audience: cleared (not limited)".to_string());
            }
        }
    }
}

pub(super) fn to_social(link: &ApiSocialLink) -> SocialLink {
    SocialLink {
        title: link.title.clone(),
        url: link.uri.clone(),
    }
}

#[cfg(test)]
mod audience_tests {
    use super::*;

    fn set(a: &[Audience]) -> Option<BTreeSet<Audience>> {
        Some(a.iter().copied().collect())
    }

    /// Runs the visibility pass the way `fetch_env` does, then this one.
    fn pull(
        base: &mut Game,
        overlay: &mut EnvOverlay,
        v: Visibility,
        a: Option<BTreeSet<Audience>>,
    ) {
        let mut changes = Vec::new();
        diff_apply_opt(
            &mut base.visibility,
            &mut overlay.visibility,
            Some(v),
            "visibility",
            &mut changes,
        );
        place_audience(base, overlay, Some(v), a, &mut changes);
    }

    /// The case the plain differential rule got wrong: the audience would
    /// have been promoted into `[game]`, beside `public`.
    #[test]
    fn a_limited_env_under_a_public_base_keeps_its_audience_in_the_overlay() {
        let mut base = Game {
            visibility: Some(Visibility::Public),
            ..Default::default()
        };
        let mut overlay = EnvOverlay::default();

        pull(
            &mut base,
            &mut overlay,
            Visibility::Limited,
            set(&[Audience::Playtesters]),
        );

        assert_eq!(base.audience, None);
        assert_eq!(overlay.visibility, Some(Visibility::Limited));
        assert_eq!(overlay.audience, set(&[Audience::Playtesters]));
    }

    #[test]
    fn a_first_pull_of_a_limited_experience_fills_the_base() {
        let mut base = Game::default();
        let mut overlay = EnvOverlay::default();

        pull(
            &mut base,
            &mut overlay,
            Visibility::Limited,
            set(&[Audience::Friends]),
        );

        assert_eq!(
            base.access(),
            Some(Access::Limited([Audience::Friends].into()))
        );
        assert_eq!(overlay, EnvOverlay::default());
    }

    /// Going public drops the env's own audience, which would now be refused,
    /// and leaves the base's alone: the base is still limited.
    #[test]
    fn an_env_that_went_public_drops_only_its_own_audience() {
        let mut base = Game {
            visibility: Some(Visibility::Limited),
            audience: set(&[Audience::Playtesters]),
            ..Default::default()
        };
        let mut overlay = EnvOverlay {
            audience: set(&[Audience::Friends]),
            ..Default::default()
        };

        pull(&mut base, &mut overlay, Visibility::Public, None);

        assert_eq!(overlay.visibility, Some(Visibility::Public));
        assert_eq!(overlay.audience, None);
        assert_eq!(base.audience, set(&[Audience::Playtesters]));
    }
}

#[cfg(test)]
mod read_remote_tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const UNIVERSE: u64 = 66778899001;

    /// A refused read says which read it was and keeps Roblox's answer under
    /// it, without naming a scope Roblox does not check there.
    #[tokio::test]
    async fn a_refused_universe_read_keeps_the_status_and_message() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("/cloud/v2/universes/{UNIVERSE}")))
            .respond_with(
                ResponseTemplate::new(403).set_body_string(r#"{"message":"Access denied"}"#),
            )
            .mount(&server)
            .await;
        let client = RbxClient::new(Some("test-key".into()), None, UNIVERSE, 1, false, None)
            .with_base_url(server.uri());

        let Err(error) = read_remote(&client).await else {
            panic!("a 403 on the universe read must fail the read");
        };
        let text = format!("{error:#}");

        assert!(text.starts_with("reading the universe: "), "{text}");
        assert!(text.contains("403"), "{text}");
        assert!(text.contains("Access denied"), "{text}");
        assert!(!text.contains("universe:read"), "{text}");
    }
}
