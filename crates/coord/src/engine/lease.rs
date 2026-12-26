// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Holds: time-limited claims that keep non-priority barriers waiting.

use super::{CoordError, Engine, Now, Output, PeerRef};
use ferrosky_proto::coord::{CoordHoldEvent, HoldBody, HoldDto, HoldState};
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// Longest hold lifetime in seconds.
const MAX_TTL_S: u32 = 600;

/// An open hold with its monotonic expiry.
#[derive(Clone, Debug)]
pub(super) struct Hold {
    pub(super) dto: HoldDto,
    pub(super) expires: Instant,
}

impl Engine {
    /// Place a hold for `from`. While any hold exists, non-priority barriers stay `requested`.
    ///
    /// # Errors
    /// [`CoordError::HoldTtl`] when `ttl_s` is outside `1..=600`.
    pub fn create_hold(
        &mut self,
        now: Now,
        from: &PeerRef,
        body: HoldBody,
    ) -> Result<HoldDto, CoordError> {
        if !(1..=MAX_TTL_S).contains(&body.ttl_s) {
            return Err(CoordError::HoldTtl(body.ttl_s));
        }
        let ttl = Duration::from_secs(u64::from(body.ttl_s));
        let dto = HoldDto {
            id: Uuid::now_v7(),
            instance: from.instance.clone(),
            reason: body.reason,
            created_at: now.timestamp(),
            expires_at: now.timestamp_after(ttl),
        };
        self.holds.push(Hold {
            dto: dto.clone(),
            expires: now.mono + ttl,
        });
        self.out.push(Output::Hold(CoordHoldEvent {
            hold: dto.clone(),
            state: HoldState::Created,
        }));
        Ok(dto)
    }

    /// Release a hold; deferred barriers start when the last hold is gone.
    ///
    /// # Errors
    /// [`CoordError::HoldNotFound`] for an unknown or already expired hold.
    pub fn release_hold(&mut self, now: Now, id: Uuid) -> Result<HoldDto, CoordError> {
        let index = self
            .holds
            .iter()
            .position(|hold| hold.dto.id == id)
            .ok_or(CoordError::HoldNotFound(id))?;
        let hold = self.holds.remove(index);
        self.out.push(Output::Hold(CoordHoldEvent {
            hold: hold.dto.clone(),
            state: HoldState::Released,
        }));
        self.advance(now);
        Ok(hold.dto)
    }

    /// Expire holds whose time is up; the caller runs [`Engine::advance`] afterwards.
    pub(super) fn expire_holds(&mut self, now: Now) {
        let (expired, open): (Vec<_>, Vec<_>) = std::mem::take(&mut self.holds)
            .into_iter()
            .partition(|hold| now.mono >= hold.expires);
        self.holds = open;
        for hold in expired {
            self.out.push(Output::Hold(CoordHoldEvent {
                hold: hold.dto,
                state: HoldState::Expired,
            }));
        }
    }

    /// Release every hold of a lost peer; the caller runs [`Engine::advance`] afterwards.
    pub(super) fn release_holds_of(&mut self, instance: &str) {
        let (mine, others): (Vec<_>, Vec<_>) = std::mem::take(&mut self.holds)
            .into_iter()
            .partition(|hold| hold.dto.instance == instance);
        self.holds = others;
        for hold in mine {
            self.out.push(Output::Hold(CoordHoldEvent {
                hold: hold.dto,
                state: HoldState::Released,
            }));
        }
    }
}
