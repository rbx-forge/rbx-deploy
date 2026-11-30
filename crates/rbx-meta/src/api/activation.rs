//! Who can play: public and private through the API key, limited through the
//! cookie.
//!
//! # Public and private
//!
//! `apis.roblox.com/legacy-develop/v1/universes/{id}/activate|deactivate`,
//! with a key holding `legacy-universe:manage`. Measured on a test universe on
//! 2026-11-05 (rbx-forge/rbx-deploy#89), once its content questionnaire was
//! filed: `activate` took an inactive private universe to active and public,
//! `deactivate` took it back to inactive and private. `activate` answered
//! **504** on the call that worked, so the status is not the result: the state
//! is read back afterwards, whatever the call answered, and a state that does
//! not match is an error.
//!
//! **They switch a universe on and off, and nothing else.** Measured on
//! 2026-11-30 on a group universe whose audience had been narrowed to Editors
//! in the Creator Hub: `activate` answered 504, and the universe read back
//! active with `audiences` still `[Editors]`, so not public, the same a minute
//! later. The #89 universe went public only because its audience already
//! included Everyone. The audience list has no key route, so before activating
//! toward `public` the state is read first, and an audience without Everyone
//! is refused before anything is sent.
//!
//! `deactivate` leaves the audience alone the same way. Measured the same day
//! on the same universe: from active with `[Editors]`, it answered 200 and the
//! universe read back inactive with `[Editors]`, steady over three reads in
//! nine seconds.
//!
//! # Who can play is two fields
//!
//! Since neither call touches the audience, a universe can be inactive with
//! `[Everyone]`, or active with `[Editors]`, and neither is public. Who can
//! play is read from both `isActive` and `audiences`, in
//! [`Access::from_state`], for the read-back here and for every read of the
//! live setting (`pull`, `init`, `check`, `sync`):
//!
//! - active: the list decides (Everyone public, the bare subset limited,
//!   Editors alone private);
//! - inactive: private, unless Playtesters is in the list, which reads as
//!   limited to playtesters.
//!
//! **The Playtesters exception is not a corner case to simplify away.**
//! Playtesters can join an inactive universe, which is what the setting is
//! for, and the Creator Hub stores Limited ⟩ Playtesters as an inactive
//! universe. Read as "inactive is private", a synced `limited =
//! ["playtesters"]` would come back as private and drift on every run.
//!
//! # The cookie, only where the key cannot reach
//!
//! The owner's rule (2026-11-30): public and private switch with the key, and
//! the cookie is used only for an audience the switch cannot reach, when one
//! is available. Two cases, decided from the state read before switching
//! ([`audience_to_write`]):
//!
//! - `public` while the audience lacks Everyone (a universe 0.20.1 made
//!   private, inactive with `[Editors]`; or a limited one going public): the
//!   cookie writes `[Everyone]` first, then the key activates.
//! - `private` while Playtesters is listed: the key deactivates first, then
//!   the cookie writes `[Editors]`.
//!
//! Both lists are what 0.20.1 sent, on the same legacy configuration PATCH.
//! The state is read back afterwards either way.
//!
//! Without a cookie, `public` is refused before any call, naming the
//! audience; `private` still switches the universe off (the safe half) and
//! then fails, naming Playtesters. Both errors say a cookie, or one change in
//! the Creator Hub, would fix it.
//!
//! The scope has no universe target. A key holding it can switch every
//! universe its owner has, which is still far less than the cookie it
//! replaces, a credential for the whole account.
//!
//! Open Cloud's `PATCH /cloud/v2/universes/{id}` no longer marks `visibility`
//! read-only in the published spec, and was tried first on 2026-11-30: it
//! answers 200 to `visibility = PUBLIC` and changes nothing, the echo and both
//! reads still saying private.
//!
//! # Limited
//!
//! A limited audience is the `audiences` list on the v2 configuration PATCH,
//! which only the cookie can send. So `limited` keeps the cookie, for the
//! audience and for the switch that goes with it: see
//! [`RbxClient::set_limited_access`].

use std::time::Duration;

use anyhow::{bail, Context, Result};
use colored::Colorize;
use rbx_core::api::{needs_scope, roblox_error};
use reqwest::StatusCode;
use serde::Deserialize;

use super::RbxClient;
use crate::config::Access;

/// How many times the state is read after a switch, and how far apart.
/// Roblox gives no figure. The 2026-11-05 measurement read it back after two
/// seconds; five reads two seconds apart span eight, which leaves room for a
/// slow replica without hiding a call that did nothing.
const READBACK_ATTEMPTS: usize = 5;
#[cfg(not(test))]
const READBACK_INTERVAL: Duration = Duration::from_secs(2);
#[cfg(test)]
const READBACK_INTERVAL: Duration = Duration::from_millis(5);

const UNIVERSE_PATH: &str = "/v1/universes";

/// What `GET develop.roblox.com/v1/universes/{id}` says about who can play.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniverseState {
    pub is_active: bool,
    /// `None` when Roblox sent no `audiences`, or one this build does not
    /// know.
    pub access: Option<Access>,
    /// The `audiences` values as read, for naming them in an error.
    pub audiences: Vec<u8>,
}

impl UniverseState {
    fn matches(&self, target: &Access) -> bool {
        self.access.as_ref() == Some(target)
    }

    /// Whether Everyone is among the audiences, which is what `activate`
    /// needs to make the universe public.
    fn includes_everyone(&self) -> bool {
        self.audiences.contains(&AUDIENCE_EVERYONE)
    }
}

/// `Public = 4` and `PlayTesters = 2` in the `audiences` list: see
/// `crate::config::Access`.
const AUDIENCE_EVERYONE: u8 = 4;
const AUDIENCE_PLAYTESTERS: u8 = 2;

impl std::fmt::Display for UniverseState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let access = match &self.access {
            Some(access) => access.to_string(),
            None => "an audience this build does not know".to_string(),
        };
        let switch = if self.is_active { "active" } else { "inactive" };
        write!(f, "{access}, {switch}")
    }
}

/// The audience list the key cannot write but `target` needs, or `None` when
/// switching with the key is enough.
///
/// `public` needs Everyone in the list: activate opens the universe to the
/// audience already stored. `private` needs Playtesters out of it: they can
/// join a switched-off universe. The list returned is what 0.20.1 sent for the
/// same target, `[Everyone]` or `[Editors]`, written with the cookie on the
/// legacy configuration PATCH.
pub fn audience_to_write(target: &Access, audiences: &[u8]) -> Option<Vec<u8>> {
    match target {
        Access::Public if !audiences.contains(&AUDIENCE_EVERYONE) => Some(target.to_audiences()),
        Access::Private if audiences.contains(&AUDIENCE_PLAYTESTERS) => Some(target.to_audiences()),
        _ => None,
    }
}

/// The audiences, as the Creator Hub names them.
pub fn audience_names(audiences: &[u8]) -> String {
    if audiences.is_empty() {
        return "none".to_string();
    }
    audiences
        .iter()
        .map(|a| match a {
            1 => "Editors".to_string(),
            2 => "Playtesters".to_string(),
            3 => "Friends (Community Members on a group experience)".to_string(),
            4 => "Everyone".to_string(),
            other => format!("unknown ({other})"),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Where a cookie comes from, for the errors that say one would help.
const COOKIE_SOURCES: &str = "--cookie, RBX_COOKIE, or a signed-in Roblox Studio";

impl RbxClient {
    /// Set who can play.
    ///
    /// `public` and `private` switch with the API key, and use the cookie
    /// only for an audience the switch cannot reach (see
    /// [`audience_to_write`]); `limited` needs the cookie throughout, because
    /// its audience list has no key route.
    pub async fn set_universe_access(&self, access: &Access) -> Result<()> {
        match access {
            Access::Limited(_) => self.set_limited_access(access).await,
            Access::Public | Access::Private => self.switch_universe(access).await,
        }
    }

    /// Activate (public) or deactivate (private) with the API key, writing
    /// the audience with the cookie first when the switch alone cannot reach
    /// `target`, then read the state back until it matches.
    async fn switch_universe(&self, target: &Access) -> Result<()> {
        let api_key = self.api_key_header()?.to_string();
        // Two literal paths rather than one with the verb spliced in, so the
        // spec-drift test can match each against Roblox's document.
        let (verb, url) = if target.is_active() {
            let path = format!("/legacy-develop/v1/universes/{}/activate", self.universe_id);
            ("activate", self.api_url(&path))
        } else {
            let path = format!(
                "/legacy-develop/v1/universes/{}/deactivate",
                self.universe_id
            );
            ("deactivate", self.api_url(&path))
        };

        // The state decides whether an audience needs writing. Going private,
        // a read that fails does not block the switch: switching off is the
        // safe direction, and the read-back after it still decides the result.
        let before = match self.get_universe_state().await {
            Ok(state) => Some(state),
            Err(error) if !target.is_active() => {
                eprintln!(
                    "{}",
                    format!(
                        "note: could not read universe {}'s audience before deactivating \
                         ({error:#}); switching off anyway",
                        self.universe_id
                    )
                    .dimmed()
                );
                None
            }
            Err(error) => return Err(error),
        };
        let before_audiences = before.map(|s| s.audiences).unwrap_or_default();
        let audience = audience_to_write(target, &before_audiences);
        let write_audience = audience.as_ref().filter(|_| self.has_cookie());

        // Going public with an audience that lacks Everyone: activate would
        // open the universe to that audience, not make it public. With no
        // cookie to fix the audience, stop before anything is sent rather
        // than after the universe is already switched on.
        if target.is_active() && audience.is_some() && write_audience.is_none() {
            bail!(
                "Universe {}'s audience is {}: it does not include Everyone, and the API key \
                 cannot change an audience. Activating would open it to that audience, not \
                 make it public, so nothing was sent.\n  \
                 With a cookie ({COOKIE_SOURCES}), `rbx` writes the audience first and then \
                 switches with the key. Or set Audience to Everyone once in the Creator Hub; \
                 after that the key alone is enough.",
                self.universe_id,
                audience_names(&before_audiences)
            );
        }

        // Toward public, the audience goes first: the universe then opens to
        // Everyone in one step. Toward private, the switch goes first, so the
        // universe closes before anything else happens.
        if target.is_active() {
            if let Some(audiences) = write_audience {
                self.write_audience(audiences).await?;
            }
        }

        // When the audience was written just above and the switch then fails,
        // the universe is half changed: say so, with what to fix.
        let audience_already_written = |error: anyhow::Error| match write_audience {
            Some(audiences) if target.is_active() => error.context(format!(
                "The audience of universe {} was already changed with the cookie, from {} to \
                 {}, before the activate failed: the universe is still switched off, and \
                 anyone the old audience let in while it was off can no longer join. Once the \
                 cause below is fixed (the key's `legacy-universe:manage` scope, or the content \
                 questionnaire), the next sync finishes the switch.",
                self.universe_id,
                audience_names(&before_audiences),
                audience_names(audiences)
            )),
            _ => error,
        };

        let response = match self
            .client
            .post(&url)
            .header("x-api-key", &api_key)
            .json(&serde_json::json!({}))
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                return Err(audience_already_written(
                    anyhow::Error::from(error)
                        .context(format!("sending {verb} for universe {}", self.universe_id)),
                ))
            }
        };
        let status = response.status();
        let body = response.text().await.unwrap_or_default();

        // A refusal is a refusal. A server error is not a result either way:
        // `activate` has answered 504 on a call that worked, so the state read
        // below is what decides.
        if status.is_client_error() {
            return Err(audience_already_written(self.refused(
                verb,
                status,
                roblox_error(status, &body),
            )));
        }
        let unsure = !status.is_success();

        if !target.is_active() {
            if let Some(audiences) = write_audience {
                self.write_audience(audiences).await.with_context(|| {
                    format!(
                        "universe {} is already switched off; only removing Playtesters from \
                         its audience failed, which the next sync retries",
                        self.universe_id
                    )
                })?;
            }
        }

        let state = self.wait_for_access(target).await?;
        // Switched off, and still open to playtesters: there was no cookie to
        // remove them. The deactivate stays done, which is the half that
        // matters.
        if *target == Access::Private
            && !state.is_active
            && matches!(state.access, Some(Access::Limited(_)))
        {
            bail!(
                "Universe {} is switched off, but its audience ({}) includes Playtesters, who \
                 can still join an inactive universe, so it reads as {}, not private. The API \
                 key cannot change an audience.\n  \
                 With a cookie ({COOKIE_SOURCES}), `rbx` removes them itself. Or remove \
                 Playtesters under Audience in the Creator Hub. Or, if they should keep access, \
                 declare `visibility = \"limited\"` with `audience = [\"playtesters\"]`, which \
                 is what the universe now is.",
                self.universe_id,
                audience_names(&state.audiences),
                state
                    .access
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default()
            );
        }
        if !state.matches(target) {
            let answered = if unsure {
                format!("answered {status}")
            } else {
                "accepted the call".to_string()
            };
            let everyone = if state.includes_everyone() {
                "includes Everyone"
            } else {
                "does not include Everyone"
            };
            bail!(
                "Roblox {answered} to {verb} universe {}, but it still reads as {state}, not \
                 {target}. Its audience is {}, which {everyone}.\n  \
                 Activate and deactivate only switch a universe on and off; the API key cannot \
                 change its audience. Set Audience in the Creator Hub, or give `rbx` a cookie \
                 ({COOKIE_SOURCES}) to write it.",
                self.universe_id,
                audience_names(&state.audiences)
            );
        }
        if unsure {
            eprintln!(
                "{}",
                format!(
                    "note: Roblox answered {status} to {verb}, and the universe reads back as \
                     {target}."
                )
                .dimmed()
            );
        }
        Ok(())
    }

    /// Write the audience list with the cookie, as 0.20.1 did for public and
    /// private: the legacy v2 configuration PATCH.
    async fn write_audience(&self, audiences: &[u8]) -> Result<()> {
        self.patch_universe_config_legacy(serde_json::json!({ "audiences": audiences }))
            .await
            .map(|_| ())
            .with_context(|| {
                format!(
                    "writing the audience ({}) with the cookie, which the API key cannot do",
                    audience_names(audiences)
                )
            })
    }

    /// The error for a 4xx on activate or deactivate.
    ///
    /// Only a 403 is a credential question. A 429 is Roblox asking to slow
    /// down, and nothing was switched; any other 4xx is reported as Roblox
    /// sent it.
    fn refused(&self, verb: &str, status: StatusCode, error: anyhow::Error) -> anyhow::Error {
        if status == StatusCode::TOO_MANY_REQUESTS {
            return error.context(format!(
                "Roblox rate-limited {verb} for universe {} (429), so nothing was switched. Run \
                 the sync again in a minute.",
                self.universe_id
            ));
        }
        if status != StatusCode::FORBIDDEN {
            return error.context(format!(
                "Roblox refused {verb} for universe {} ({status}).",
                self.universe_id
            ));
        }
        let error = needs_scope(error, "legacy-universe:manage", &format!("{verb} universe"));
        if verb == "activate" {
            // Measured on 2026-11-05: without the content questionnaire, the
            // same key answers 403 code 3, "You are not authorized to
            // configure this universe", which reads like a missing scope.
            error.context(format!(
                "Failed to activate universe {}. Roblox returns the same 403 for both of:\n    \
                 1. The key lacks `legacy-universe:manage`.\n    \
                 2. The experience's content questionnaire has not been filed, which Roblox \
                 needs before it can be opened.\n  \
                 Check Creator Hub > <experience> > Audience for what is still missing.",
                self.universe_id
            ))
        } else {
            error.context(format!(
                "Failed to deactivate universe {}.",
                self.universe_id
            ))
        }
    }

    /// Read the state until it matches `target`, or the attempts run out.
    /// Returns the last state read either way; the caller decides.
    ///
    /// The switch has been sent by now, so a read that fails (a 5xx, a dropped
    /// connection) is tried again within the same attempts rather than ending
    /// the run on a state nobody has seen. Only when every attempt failed is
    /// that the error.
    async fn wait_for_access(&self, target: &Access) -> Result<UniverseState> {
        let mut last: Option<Result<UniverseState>> = None;
        for attempt in 0..READBACK_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(READBACK_INTERVAL).await;
            }
            let read = self.get_universe_state().await;
            if matches!(&read, Ok(state) if state.matches(target)) {
                return read;
            }
            // A state, even a wrong one, is worth more than an error.
            if read.is_ok() || !matches!(last, Some(Ok(_))) {
                last = Some(read);
            }
        }
        match last {
            Some(Ok(state)) => Ok(state),
            Some(Err(error)) => Err(error.context(format!(
                "the {} was sent, but the universe's state could not be read back in {} \
                 attempts; check it in the Creator Hub",
                if target.is_active() {
                    "activate"
                } else {
                    "deactivate"
                },
                READBACK_ATTEMPTS
            ))),
            None => bail!("no read-back attempt was made"),
        }
    }
}

impl RbxClient {
    /// Who can play, and whether the universe is switched on.
    ///
    /// Anonymous: the endpoint answers both to a caller with no credential
    /// (measured 2026-10-05), which is also how `pull` reads the audience.
    pub async fn get_universe_state(&self) -> Result<UniverseState> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct DevelopUniverse {
            is_active: Option<bool>,
            #[serde(default)]
            audiences: Option<Vec<u8>>,
        }

        let url = self.legacy_url(&format!("{UNIVERSE_PATH}/{}", self.universe_id));
        let response = self.client.get(&url).send().await?;
        let status = response.status();
        let body = response.text().await?;
        if !status.is_success() {
            return Err(roblox_error(status, &body)
                .context("reading the universe's state back from develop.roblox.com"));
        }
        let parsed: DevelopUniverse = serde_json::from_str(&body)
            .with_context(|| format!("parsing GET /v1/universes/{}", self.universe_id))?;
        let Some(is_active) = parsed.is_active else {
            bail!(
                "GET /v1/universes/{} did not say whether the universe is active: {body}",
                self.universe_id
            );
        };
        // An absent list stays unknown rather than reading as private.
        let access = parsed
            .audiences
            .as_deref()
            .and_then(|audiences| Access::from_state(is_active, audiences));
        Ok(UniverseState {
            is_active,
            access,
            audiences: parsed.audiences.unwrap_or_default(),
        })
    }
}

#[cfg(test)]
mod tests;
