// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Backlash of the focuser outside of autofocus runs.

use ferrosky_autofocus::run::{Approach, Backlash};
use ferrosky_core::CancellationToken;
use ferrosky_core::error::DeviceResult;
use ferrosky_equipment::FocuserHandle;

use crate::core::{CoreHandle, FocuserTarget};

impl CoreHandle {
    /// Move the focuser and end on the side that the backlash setting asks for. Extra steps per
    /// direction shift the scale of the focuser, so only an autofocus run uses them.
    pub(crate) async fn move_focuser(
        &self,
        focuser: &FocuserHandle,
        target: FocuserTarget,
        ct: &CancellationToken,
    ) -> DeviceResult<i32> {
        let state = focuser.state();
        let backlash = self.profiles().active().settings.autofocus.backlash;
        if let (Some(caps), Some(status)) = (state.capabilities, state.status)
            && let Some((beyond, position)) =
                overshoot(backlash, status.position, target, caps.max_step)
        {
            focuser.move_to(beyond, ct).await?;
            return focuser.move_to(position, ct).await;
        }
        match target {
            FocuserTarget::Absolute(position) => focuser.move_to(position, ct).await,
            FocuserTarget::Relative(steps) => focuser.move_relative(steps, ct).await,
        }
    }
}

/// The turning point and the target of a move that has to go past its target, or `None` when the
/// move already ends in the right direction or the focuser has no room for it.
fn overshoot(
    backlash: Backlash,
    from: i32,
    target: FocuserTarget,
    max_step: i32,
) -> Option<(i32, i32)> {
    let Backlash::Overshoot { steps, approach } = backlash else {
        return None;
    };
    let position = match target {
        FocuserTarget::Absolute(position) => position,
        FocuserTarget::Relative(delta) => from.checked_add(delta)?,
    };
    let steps = i32::try_from(steps).ok().filter(|steps| *steps > 0)?;
    let beyond = match approach {
        Approach::Inward if position > from => position.checked_add(steps)?,
        Approach::Outward if position < from => position.checked_sub(steps)?,
        _ => return None,
    };
    let range = 0..=max_step;
    (range.contains(&position) && range.contains(&beyond)).then_some((beyond, position))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_moves_against_the_final_direction_go_past_the_target() {
        let inward = Backlash::Overshoot {
            steps: 100,
            approach: Approach::Inward,
        };
        let outward = Backlash::Overshoot {
            steps: 100,
            approach: Approach::Outward,
        };
        let to = FocuserTarget::Absolute;
        for (backlash, target, expected) in [
            (inward, to(1200), Some((1300, 1200))),
            (inward, to(800), None),
            (outward, to(800), Some((700, 800))),
            (outward, to(1200), None),
            (outward, FocuserTarget::Relative(-50), Some((850, 950))),
            (inward, to(1000), None),
            // No room to go past the target.
            (outward, to(50), None),
            (inward, to(1950), None),
            (Backlash::Disabled, to(1200), None),
        ] {
            assert_eq!(
                overshoot(backlash, 1000, target, 2000),
                expected,
                "{backlash:?} {target:?}"
            );
        }
    }
}
