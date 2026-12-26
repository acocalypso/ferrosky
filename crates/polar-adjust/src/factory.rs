// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Any supported adjuster from its kind and address.

use std::sync::Arc;

use ferrosky_core::error::DeviceResult;

use crate::adjuster::{AdjusterKind, PolarAdjuster};
use crate::engagement::EngagementState;
use crate::mlastro::MlastroAdjuster;
use crate::motor::MotorAdjuster;
use crate::port::Address;
use crate::settings::AdjusterSettings;

/// An adjuster of `kind` at `address`. Opens nothing; an address the controller cannot be reached
/// at is refused.
///
/// `engagement` should live as long as the process, see [`EngagementState`].
pub fn create_adjuster(
    kind: AdjusterKind,
    address: &Address,
    settings: AdjusterSettings,
    engagement: EngagementState,
) -> DeviceResult<Arc<dyn PolarAdjuster>> {
    Ok(match kind {
        AdjusterKind::MlastroRpa => Arc::new(MlastroAdjuster::new(address, settings, engagement)?),
        _ => Arc::new(MotorAdjuster::new(kind, address, settings, engagement)?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_takes_its_own_addresses() {
        let serial = Address::Serial("COM99".into());
        let network = |kind| Address::parse_network(kind, "10.0.0.7").unwrap();
        let tcp = network(AdjusterKind::Aapa);
        let socket = network(AdjusterKind::MlastroRpa);
        let works = |kind, address: &Address| {
            let settings = AdjusterSettings::defaults(kind);
            create_adjuster(kind, address, settings, EngagementState::default())
                .is_ok_and(|adjuster| adjuster.kind() == kind)
        };
        for (kind, expected) in [
            (AdjusterKind::AvalonUpa, [true, false, false]),
            (AdjusterKind::Oapa, [true, true, false]),
            (AdjusterKind::Aapa, [true, true, false]),
            (AdjusterKind::MlastroRpa, [true, false, true]),
        ] {
            let actual = [&serial, &tcp, &socket].map(|address| works(kind, address));
            assert_eq!(actual, expected, "{kind:?}");
        }
    }
}
