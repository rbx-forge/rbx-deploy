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
use serde::Deserialize;

use super::RbxClient;
use crate::config::Access;

/// How many times the state is read after a switch, and how far apart.
/// Roblox gives no figure. The 2026-11-05 measurement read it back after two
/// seconds; ten leaves room for a slow replica without hiding a call that did
/// nothing.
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
}

impl UniverseState {
    fn matches(&self, target: &Access) -> bool {
        self.is_active == target.is_active() && self.access.as_ref() == Some(target)
    }
}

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

impl RbxClient {
    /// Set who can play.
    ///
    /// `public` and `private` go through the API key alone; `limited` needs
    /// the cookie, because its audience list has no key route.
    pub async fn set_universe_access(&self, access: &Access) -> Result<()> {
        match access {
            Access::Limited(_) => self.set_limited_access(access).await,
            Access::Public | Access::Private => self.switch_universe(access).await,
        }
    }

    /// Activate (public) or deactivate (private) with the API key, then read
    /// the state back until it matches.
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

        let response = self
            .client
            .post(&url)
            .header("x-api-key", &api_key)
            .json(&serde_json::json!({}))
            .send()
            .await
            .with_context(|| format!("sending {verb} for universe {}", self.universe_id))?;
        let status = response.status();
        let body = response.text().await.unwrap_or_default();

        // A refusal is a refusal. A server error is not a result either way:
        // `activate` has answered 504 on a call that worked, so the state read
        // below is what decides.
        if status.is_client_error() {
            return Err(self.refused(verb, roblox_error(status, &body)));
        }
        let unsure = !status.is_success();

        let state = self.wait_for_access(target).await?;
        if !state.matches(target) {
            let answered = if unsure {
                format!("answered {status}")
            } else {
                "accepted the call".to_string()
            };
            bail!(
                "Roblox {answered} to {verb} universe {}, but it still reads as {state}, not \
                 {target}.\n  \
                 Activate and deactivate only switch a universe on and off. An audience left by \
                 a `limited` setting is not cleared by them: set it in the Creator Hub \
                 (Audience), or sync `visibility = \"limited\"` with the cookie first.",
                self.universe_id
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

    /// The error for a 4xx on activate or deactivate.
    fn refused(&self, verb: &str, error: anyhow::Error) -> anyhow::Error {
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
    async fn wait_for_access(&self, target: &Access) -> Result<UniverseState> {
        let mut state = self.get_universe_state().await?;
        for _ in 1..READBACK_ATTEMPTS {
            if state.matches(target) {
                break;
            }
            tokio::time::sleep(READBACK_INTERVAL).await;
            state = self.get_universe_state().await?;
        }
        Ok(state)
    }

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
        Ok(UniverseState {
            is_active,
            access: parsed.audiences.as_deref().and_then(Access::from_audiences),
        })
    }
}

#[cfg(test)]
mod tests;
