//! Media, and the per-env overlays that replace parts of a `[game]` or
//! `[media]` block.
//!
//! An overlay is the same shape with every field optional: absent means keep
//! what the base said, present means replace it. That is the whole rule, and it
//! is why these two live together.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::*;

/// What `icon` declares: a PNG to show, or `false` for no icon at all.
///
/// Absent is a third meaning, held by the `Option` around this: the icon is
/// not managed, and `sync` leaves whatever Roblox has. `false` is how a config
/// says "none" in TOML, which has no null.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IconSetting {
    /// A PNG path, relative to the config file.
    File(PathBuf),
    /// No icon: `sync` removes the one Roblox holds.
    Removed,
}

impl IconSetting {
    /// The file, when this declares one.
    pub fn file(&self) -> Option<&Path> {
        match self {
            Self::File(path) => Some(path),
            Self::Removed => None,
        }
    }
}

impl From<PathBuf> for IconSetting {
    fn from(path: PathBuf) -> Self {
        Self::File(path)
    }
}

impl From<&str> for IconSetting {
    fn from(path: &str) -> Self {
        Self::File(PathBuf::from(path))
    }
}

impl Serialize for IconSetting {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::File(path) => path.serialize(serializer),
            Self::Removed => serializer.serialize_bool(false),
        }
    }
}

impl<'de> Deserialize<'de> for IconSetting {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl serde::de::Visitor<'_> for Visitor {
            type Value = IconSetting;

            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a PNG path, or false for no icon")
            }

            fn visit_str<E: serde::de::Error>(self, path: &str) -> Result<IconSetting, E> {
                Ok(IconSetting::File(PathBuf::from(path)))
            }

            fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<IconSetting, E> {
                if value {
                    Err(E::custom(
                        "icon = true names no image: give a PNG path, or false for no icon",
                    ))
                } else {
                    Ok(IconSetting::Removed)
                }
            }
        }

        deserializer.deserialize_any(Visitor)
    }
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for IconSetting {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "IconSetting".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "A PNG path relative to the config file, or false for no icon.",
            "anyOf": [{ "type": "string" }, { "const": false }]
        })
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MediaConfig {
    /// The game icon: a PNG path relative to the config file, or `false` to
    /// remove the icon. Absent leaves the icon as it is on Roblox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<IconSetting>,

    /// Up to 10 thumbnail PNG paths, in display order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub thumbnails: Vec<PathBuf>,

    /// Up to 5 PNG paths for the **Home Page** thumbnails, a set separate
    /// from `thumbnails` (the experience's page). Roblox serves them through
    /// a personalization configuration that picks one per player and keeps
    /// statistics; `sync` replaces the images in the active configuration,
    /// which keeps those statistics, and creates one only when none is active.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub home_thumbnails: Vec<PathBuf>,

    /// Destination directory for `pull --accept-remote` downloads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,

    /// Apply alpha bleed to PNG icons/thumbnails before uploading (default: true).
    #[serde(default = "default_true")]
    pub bleed: bool,

    /// Write a *translation* of the icon and thumbnails, for this language,
    /// instead of the experience's own.
    ///
    /// Unset, the default, means the experience's own media: what the Creator
    /// Hub's thumbnails page shows and every player sees unless a translation
    /// replaces it. Set, the media goes through Roblox's localization API as
    /// that language's translation, which is shown only to players in that
    /// language in place of the experience's own. The Creator Hub shows it
    /// only for a language added under Localization, and offers no locale such
    /// as `en_us` there, so a set can be served to players and appear nowhere in
    /// the Creator Hub. The experience's source
    /// language cannot be named here: Roblox refuses it on that API.
    ///
    /// This defaulted to `"en_us"` until 0.10.1, which quietly made every
    /// project's media an English (US) translation rather than its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_code: Option<String>,
}

impl Default for MediaConfig {
    fn default() -> Self {
        Self {
            icon: None,
            thumbnails: Vec::new(),
            home_thumbnails: Vec::new(),
            dir: None,
            bleed: true,
            language_code: None,
        }
    }
}

impl MediaConfig {
    pub(crate) fn is_default(&self) -> bool {
        self.icon.is_none()
            && self.thumbnails.is_empty()
            && self.home_thumbnails.is_empty()
            && self.dir.is_none()
            && self.bleed
            && self.language_code.is_none()
    }

    /// Which set of media this configuration writes.
    pub fn target(&self) -> MediaSet {
        match &self.language_code {
            None => MediaSet::Own,
            Some(code) => MediaSet::Translation(code.clone()),
        }
    }
}

/// The two sets of media an experience has, which Roblox stores and serves
/// through unrelated endpoints, and whose ids mean nothing to each other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MediaSet {
    /// The experience's own icon and thumbnails, in its source language.
    Own,
    /// A translation for one language code.
    Translation(String),
}

impl MediaSet {
    /// How the lockfile records it: `own`, or the language code.
    pub fn lock_key(&self) -> String {
        match self {
            Self::Own => "own".to_string(),
            Self::Translation(code) => code.clone(),
        }
    }

    /// For a human: where this set lives in the Creator Hub.
    pub fn describe(&self) -> String {
        match self {
            Self::Own => "the experience's own media".to_string(),
            Self::Translation(code) => {
                format!("the {code} translation")
            }
        }
    }
}

fn default_true() -> bool {
    true
}

/// Per-env overlay layered on top of `[game]` + `[media]` when the matching
/// `--env` is targeted. All fields are optional; missing fields fall through to
/// the base values.
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Default, Clone, PartialEq, Deserialize, Serialize)]
pub struct EnvOverlay {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_size: Option<u32>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice_chat: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow_copying: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Visibility>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub audience: Option<BTreeSet<Audience>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub studio_access_to_apis_allowed: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh_and_image_apis_allowed: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub beta_mode: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub private_server: Option<PrivateServer>,

    #[serde(default, skip_serializing_if = "Devices::is_empty")]
    pub devices: Devices,

    #[serde(default, skip_serializing_if = "SocialLinks::is_empty")]
    pub social_links: SocialLinks,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_fill: Option<ServerFill>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<Permissions>,

    #[serde(default, skip_serializing_if = "Avatar::is_empty")]
    pub avatar: Avatar,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub paid_access: Option<PaidAccess>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub genre: Option<Genre>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_avatar_settings: Option<PathBuf>,

    #[serde(default, skip_serializing_if = "MediaOverlay::is_empty")]
    pub media: MediaOverlay,
}

impl EnvOverlay {
    pub fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.description.is_none()
            && self.server_size.is_none()
            && self.voice_chat.is_none()
            && self.allow_copying.is_none()
            && self.visibility.is_none()
            && self.audience.is_none()
            && self.studio_access_to_apis_allowed.is_none()
            && self.mesh_and_image_apis_allowed.is_none()
            && self.beta_mode.is_none()
            && self.private_server.is_none()
            && self.devices.is_empty()
            && self.social_links.is_empty()
            && self.server_fill.is_none()
            && self.permissions.is_none()
            && self.avatar.is_empty()
            && self.paid_access.is_none()
            && self.genre.is_none()
            && self.engine_avatar_settings.is_none()
            && self.media.is_empty()
    }
}

#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MediaOverlay {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<IconSetting>,

    /// `Some(vec)` overrides base thumbnails; `None` means inherit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnails: Option<Vec<PathBuf>>,

    /// `Some(vec)` overrides base Home Page thumbnails; `None` means inherit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_thumbnails: Option<Vec<PathBuf>>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub bleed: Option<bool>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub language_code: Option<String>,
}

impl MediaOverlay {
    pub fn is_empty(&self) -> bool {
        self.icon.is_none()
            && self.thumbnails.is_none()
            && self.home_thumbnails.is_none()
            && self.dir.is_none()
            && self.bleed.is_none()
            && self.language_code.is_none()
    }
}
