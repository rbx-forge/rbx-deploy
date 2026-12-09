//! What one resource Roblox lists looks like as a lockfile entry.
//!
//! Shared by `pull`, which writes these entries, by the live check, which
//! compares them with the ones already in the lockfile, and by `sync`, which
//! plans against them: one conversion, so the three cannot disagree about what
//! Roblox said. `icon_hash` is always `None` here: it hashes a local file,
//! which Roblox knows nothing of.
//!
//! `prior` is the entry this one replaces, if any. It speaks for a price
//! Roblox leaves out, so that a value nobody changed never reads as changed.

use crate::api::models::{Badge, DeveloperProduct, GamePass};
use crate::lockfile::{BadgeLock, PassLock, ProductLock};

/// A listed pass.
pub(crate) fn pass_lock(pass: &GamePass, id: u64, prior: Option<&PassLock>) -> PassLock {
    PassLock {
        id,
        name: pass.name.as_deref().unwrap_or("unnamed").to_string(),
        // `priceInformation` is optional in the response, and the
        // specification does not say when it is left out. A price that is not
        // reported is therefore not read as a pass that lost its price: what
        // the lockfile recorded stands, or a config that still states the
        // price would plan to send it on every run.
        price: pass.price().or(prior.and_then(|p| p.price)),
        description: pass.description.clone(),
        icon_asset_id: pass.icon_asset_id,
        icon_hash: None,
        for_sale: pass.is_for_sale.unwrap_or(true),
        // The measured value: a config that declares no `managed_pricing`
        // raises no diff, so there is nothing to go phantom.
        managed_pricing: pass.is_managed_pricing_enabled,
        trial: pass.is_trial_enabled,
    }
}

/// A badge. `enabled_when_unsaid` is what an absent `enabled` means. The
/// keyed listing reports `enabled` for every badge, disabled ones included; a
/// listing that leaves disabled badges out returns enabled ones only, and a
/// badge fetched by id because the listing left it out is a disabled one.
pub(crate) fn badge_lock(badge: &Badge, id: u64, enabled_when_unsaid: bool) -> BadgeLock {
    BadgeLock {
        id,
        name: badge.name.as_deref().unwrap_or("unnamed").to_string(),
        description: badge.description.clone(),
        enabled: badge.enabled.unwrap_or(enabled_when_unsaid),
        icon_asset_id: badge.icon_image_id,
        icon_hash: None,
    }
}

/// A listed developer product.
pub(crate) fn product_lock(
    product: &DeveloperProduct,
    id: u64,
    prior: Option<&ProductLock>,
) -> ProductLock {
    ProductLock {
        id,
        name: product.name.as_deref().unwrap_or("unnamed").to_string(),
        // As for a pass: unreported, the recorded price stands.
        price: product
            .price()
            .or(prior.map(|p| p.price))
            .unwrap_or_default(),
        description: product.description.clone(),
        icon_asset_id: product.icon_image_asset_id,
        icon_hash: None,
        for_sale: product.is_for_sale.unwrap_or(true),
        managed_pricing: product.is_managed_pricing_enabled,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    fn recorded_pass() -> PassLock {
        PassLock {
            id: 1,
            name: "VIP".into(),
            price: Some(499),
            description: None,
            icon_asset_id: None,
            icon_hash: None,
            for_sale: true,
            managed_pricing: Some(false),
            trial: Some(false),
        }
    }

    fn recorded_product() -> ProductLock {
        ProductLock {
            id: 2,
            name: "Coins".into(),
            price: 99,
            description: None,
            icon_asset_id: None,
            icon_hash: None,
            for_sale: true,
            managed_pricing: Some(false),
        }
    }

    fn pass(value: serde_json::Value) -> GamePass {
        serde_json::from_value(value).unwrap()
    }

    fn product(value: serde_json::Value) -> DeveloperProduct {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_reported_price_is_the_price() {
        let listed = pass(json!({
            "gamePassId": 1, "name": "VIP", "isForSale": true,
            "priceInformation": { "defaultPriceInRobux": 599 }
        }));

        assert_eq!(
            pass_lock(&listed, 1, Some(&recorded_pass())).price,
            Some(599)
        );
    }

    /// The response carries no price: what was recorded stands, and nothing
    /// reads as changed.
    #[test]
    fn a_price_roblox_does_not_report_keeps_the_recorded_one() {
        let listed = pass(json!({ "gamePassId": 1, "name": "VIP", "isForSale": false }));
        assert_eq!(
            pass_lock(&listed, 1, Some(&recorded_pass())).price,
            Some(499)
        );
        assert_eq!(
            pass_lock(&listed, 1, None).price,
            None,
            "with nothing recorded, an unreported price is no price"
        );

        let listed = product(json!({ "productId": 2, "name": "Coins", "isForSale": false }));
        assert_eq!(
            product_lock(&listed, 2, Some(&recorded_product())).price,
            99
        );
        assert_eq!(product_lock(&listed, 2, None).price, 0);
    }

    /// Roblox's name for it, which a fixture spelling it otherwise would
    /// still pass while every listed pass read as "never recorded".
    #[test]
    fn the_trial_is_read_from_the_listing() {
        let listed = pass(json!({ "gamePassId": 1, "name": "VIP", "isTrialEnabled": true }));
        assert_eq!(pass_lock(&listed, 1, None).trial, Some(true));
        assert_eq!(
            pass_lock(&pass(json!({ "gamePassId": 1 })), 1, None).trial,
            None
        );
    }
}
