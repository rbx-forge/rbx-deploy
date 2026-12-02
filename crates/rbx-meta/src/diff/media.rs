//! The icon and the thumbnails: which files have to be uploaded, and in what
//! order the result has to be arranged.

use std::path::{Path, PathBuf};

use anyhow::Result;

use crate::config::{IconSetting, MediaConfig};
use crate::lockfile::MediaLockfile;
use rbx_core::image::{hash_bytes, process_image};

use super::*;

pub(crate) fn build_icon_plan(
    media: &MediaConfig,
    media_lock: &MediaLockfile,
    config_dir: &Path,
) -> Result<IconPlan> {
    let icon = match &media.icon {
        None => return Ok(IconPlan::None),
        // Against the lockfile alone: the icon it records is what a removal
        // would take away. `refresh_icon` corrects this with what Roblox holds.
        // `false` reaches the experience's own icon only. A translation env
        // inherits it from `[media]` and cannot unset it in an overlay, so it
        // is not refused there: the translation's icon is left as it is.
        Some(IconSetting::Removed) if media.language_code.is_some() => return Ok(IconPlan::None),
        Some(IconSetting::Removed) => {
            return Ok(if media_lock.icon.is_some() {
                IconPlan::Remove
            } else {
                IconPlan::None
            })
        }
        Some(IconSetting::File(icon)) => icon,
    };

    let path = config_dir.join(icon);
    let bytes = process_image(&path, media.bleed)?;
    let hash = hash_bytes(&bytes);

    let lock_hash = media_lock.icon.as_ref().map(|i| i.hash.as_str());
    if lock_hash == Some(hash.as_str()) {
        return Ok(IconPlan::None);
    }

    Ok(IconPlan::Upload {
        bytes,
        hash,
        path: icon.clone(),
    })
}

/// The own icon's plan, brought up to date with the icon Roblox holds now.
#[derive(Debug)]
pub(crate) struct RefreshedIcon {
    pub plan: IconPlan,
    /// The icon was changed on Roblox since the lockfile recorded it, and the
    /// plan writes over it: one line, spelled as the other fields' are.
    pub newer: Option<String>,
}

/// Bring the experience's own icon plan up to date with `live`, the image the
/// start place holds now (`None`: no icon).
///
/// `build_icon_plan` compares the config with the lockfile, so an icon changed
/// on the Creator Hub, or a start place that holds another one, looked in
/// sync. The rule is the other fields' (see [`crate::refresh`]): Roblox is
/// what the plan writes against, and the lockfile tells a change made there,
/// which the run refuses to write over unless asked.
pub(crate) fn refresh_icon(
    plan: IconPlan,
    media: &MediaConfig,
    lock: &MediaLockfile,
    live: Option<u64>,
) -> RefreshedIcon {
    let locked = lock.icon.as_ref().and_then(|m| m.image_id);
    let plan = match (&media.icon, plan) {
        (None, plan) => plan,
        (Some(IconSetting::Removed), _) => match live {
            Some(_) => IconPlan::Remove,
            None => IconPlan::None,
        },
        // A changed file is uploaded whatever Roblox holds.
        (Some(IconSetting::File(_)), plan @ IconPlan::Upload { .. }) => plan,
        (Some(IconSetting::File(_)), plan) => match locked {
            Some(id) if live != Some(id) => IconPlan::Restore { image_id: id },
            Some(_) => IconPlan::None,
            // Nothing recorded to set back: the plan stands as built.
            None => plan,
        },
    };
    let newer = match locked {
        Some(id) if live != Some(id) && !matches!(plan, IconPlan::None) => Some(format!(
            "icon: lockfile image {id}, Roblox {}",
            live.map_or_else(|| "none".to_string(), |live| format!("image {live}"))
        )),
        _ => None,
    };
    RefreshedIcon { plan, newer }
}

pub(crate) fn build_thumbnail_plan(
    media: &MediaConfig,
    media_lock: &MediaLockfile,
    config_dir: &Path,
) -> Result<ThumbnailPlan> {
    let mut plan = ThumbnailPlan::default();

    // Compute hash for each local thumbnail.
    let mut local: Vec<(PathBuf, Vec<u8>, String)> = Vec::new();
    for thumb in &media.thumbnails {
        let path = config_dir.join(thumb);
        let bytes = process_image(&path, media.bleed)?;
        let hash = hash_bytes(&bytes);
        local.push((thumb.clone(), bytes, hash));
    }

    // Match each local hash against a lockfile entry; consume each lockfile entry at most once.
    let mut used = vec![false; media_lock.thumbnails.len()];

    for (idx, (path, bytes, hash)) in local.iter().enumerate() {
        let mut matched = None;
        for (i, lock_entry) in media_lock.thumbnails.iter().enumerate() {
            if used[i] {
                continue;
            }
            if lock_entry.hash == *hash {
                matched = Some((i, lock_entry.image_id));
                break;
            }
        }

        match matched {
            Some((lock_idx, Some(image_id))) => {
                used[lock_idx] = true;
                plan.slots.push(ThumbSlot::Keep {
                    hash: hash.clone(),
                    image_id,
                });
            }
            Some((lock_idx, None)) => {
                // Lockfile entry without an image_id: treat as new upload.
                used[lock_idx] = true;
                plan.uploads.push(ThumbUpload {
                    bytes: bytes.clone(),
                    hash: hash.clone(),
                    path: path.clone(),
                    slot_index: idx,
                });
                plan.slots.push(ThumbSlot::NewUpload { hash: hash.clone() });
            }
            None => {
                plan.uploads.push(ThumbUpload {
                    bytes: bytes.clone(),
                    hash: hash.clone(),
                    path: path.clone(),
                    slot_index: idx,
                });
                plan.slots.push(ThumbSlot::NewUpload { hash: hash.clone() });
            }
        }
    }

    // Any lockfile entries not consumed → delete.
    for (i, lock_entry) in media_lock.thumbnails.iter().enumerate() {
        if !used[i] {
            if let Some(image_id) = lock_entry.image_id {
                plan.deletes.push(image_id);
            }
        }
    }

    // Detect a pure reorder: the same images stay, only their order changed.
    // With no uploads or deletes, `is_empty()` would otherwise hide this and
    // the reorder would never be sent to Roblox.
    if plan.deletes.is_empty() && plan.uploads.is_empty() {
        let want: Vec<u64> = plan
            .slots
            .iter()
            .filter_map(|s| match s {
                ThumbSlot::Keep { image_id, .. } => Some(*image_id),
                ThumbSlot::NewUpload { .. } => None,
            })
            .collect();
        let have: Vec<u64> = media_lock
            .thumbnails
            .iter()
            .filter_map(|m| m.image_id)
            .collect();
        plan.needs_reorder = want != have;
    }

    Ok(plan)
}

/// The Home Page thumbnails, matched by hash against the lockfile like the
/// experience's thumbnails, each lockfile entry consumed at most once so a
/// duplicated file is uploaded twice rather than listed twice.
pub(crate) fn build_home_thumbnail_plan(
    media: &MediaConfig,
    media_lock: &MediaLockfile,
    config_dir: &Path,
) -> Result<HomeThumbnailPlan> {
    let mut plan = HomeThumbnailPlan::default();
    let mut used = vec![false; media_lock.home_thumbnails.len()];

    for file in &media.home_thumbnails {
        let bytes = process_image(&config_dir.join(file), media.bleed)?;
        let hash = hash_bytes(&bytes);
        let matched = media_lock
            .home_thumbnails
            .iter()
            .enumerate()
            .find(|(i, entry)| !used[*i] && entry.hash == hash);
        match matched {
            Some((i, entry)) => {
                used[i] = true;
                plan.slots.push(HomeSlot::Keep {
                    hash,
                    id: entry.homepage_thumbnail_id.clone(),
                });
            }
            None => {
                plan.slots.push(HomeSlot::New { hash: hash.clone() });
                plan.uploads.push(HomeUpload {
                    bytes,
                    hash,
                    path: file.clone(),
                });
            }
        }
    }

    plan.deletes = media_lock
        .home_thumbnails
        .iter()
        .enumerate()
        .filter(|(i, _)| !used[*i])
        .map(|(_, entry)| entry.homepage_thumbnail_id.clone())
        .collect();

    let kept: Vec<&str> = plan
        .slots
        .iter()
        .filter_map(|slot| match slot {
            HomeSlot::Keep { id, .. } => Some(id.as_str()),
            HomeSlot::New { .. } => None,
        })
        .collect();
    let locked: Vec<&str> = media_lock
        .home_thumbnails
        .iter()
        .map(|entry| entry.homepage_thumbnail_id.as_str())
        .collect();
    plan.needs_update = !plan.uploads.is_empty() || !plan.deletes.is_empty() || kept != locked;

    Ok(plan)
}
