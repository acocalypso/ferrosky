// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016-2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.Equipment/Equipment/MyGuider/PHD2/Phd2Profile.cs

//! PHD2 equipment profiles (`get_profiles`, `get_profile`), port of `Phd2Profile`.

use ferrosky_proto::phd2::Phd2ProfileDto;
use serde::{Deserialize, Serialize};

/// A PHD2 equipment profile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Phd2Profile {
    /// PHD2 profile id.
    pub id: i32,
    /// Name.
    pub name: String,
}

impl Phd2Profile {
    /// Find a profile by name (exact first, then case-insensitive) or by numeric id.
    #[must_use]
    pub fn find<'a>(profiles: &'a [Self], key: &str) -> Option<&'a Self> {
        profiles
            .iter()
            .find(|p| p.name == key)
            .or_else(|| profiles.iter().find(|p| p.name.eq_ignore_ascii_case(key)))
            .or_else(|| {
                key.trim()
                    .parse::<i32>()
                    .ok()
                    .and_then(|id| profiles.iter().find(|p| p.id == id))
            })
    }
}

impl From<Phd2Profile> for Phd2ProfileDto {
    fn from(p: Phd2Profile) -> Self {
        Self {
            id: p.id,
            name: p.name,
        }
    }
}

impl From<Phd2ProfileDto> for Phd2Profile {
    fn from(p: Phd2ProfileDto) -> Self {
        Self {
            id: p.id,
            name: p.name,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_by_name_or_id() {
        let ps = vec![
            Phd2Profile {
                id: 1,
                name: "Simulator".into(),
            },
            Phd2Profile {
                id: 3,
                name: "Rig".into(),
            },
        ];
        assert_eq!(Phd2Profile::find(&ps, "rig").map(|p| p.id), Some(3));
        assert_eq!(Phd2Profile::find(&ps, "1").map(|p| p.id), Some(1));
        assert!(Phd2Profile::find(&ps, "x").is_none());
        let dto: Phd2ProfileDto = ps[0].clone().into();
        assert_eq!(Phd2Profile::from(dto), ps[0]);
    }
}
