// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Translation between INDI vectors and the Ferrosky equipment property interface.

use std::collections::BTreeMap;

use ferrosky_equipment::properties::{DeviceProperty, PropertyType};
use serde_json::{Map, Value};
use thiserror::Error;

use crate::property::{
    MemberDefinition, MemberValue, Permission, PropertyKey, PropertyState, PropertyStore,
    VectorDefinition,
};
use crate::write::{PrepareWriteError, PreparedWrite};

/// Changes to one INDI vector, prepared together so exclusive switches are sent atomically.
#[derive(Debug, PartialEq)]
pub struct VectorWrite {
    /// Vector to write.
    pub key: PropertyKey,
    /// Requested values by member name.
    pub values: Vec<(String, MemberValue)>,
}

/// A requested equipment property change failed validation.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PropertyPatchError {
    /// The property or member no longer exists on the device.
    #[error("unknown INDI property {0}")]
    Unknown(String),
    /// The driver has not advertised write access for this member.
    #[error("INDI property {0} is read-only")]
    ReadOnly(String),
    /// The supplied JSON value does not match the member type or range.
    #[error("invalid value for INDI property {0}")]
    InvalidValue(String),
    /// The requested change cannot be represented as a valid vector write.
    #[error("invalid INDI vector {name}: {source}")]
    InvalidVector {
        /// Vector whose writes could not be grouped.
        name: String,
        /// Reason the vector write is invalid.
        source: PrepareWriteError,
    },
}

/// Projects the current scalar properties for one device into the shared equipment interface.
///
/// Names use vector/member paths. Percent signs and slashes within an INDI name are escaped.
/// Write-only values are hidden and binary image members are omitted.
#[must_use]
pub fn properties(store: &PropertyStore, device: &str) -> Vec<DeviceProperty> {
    members(store, device)
        .filter_map(|(vector, member)| {
            let (ty, value) = match &member.value {
                MemberValue::Number(value) => (PropertyType::Number, Value::from(*value)),
                MemberValue::Switch(value) => (PropertyType::Boolean, Value::from(*value)),
                MemberValue::Text(value) => (PropertyType::String, Value::from(value.clone())),
                MemberValue::Light(value) => {
                    (PropertyType::String, Value::from(state_name(*value)))
                }
                MemberValue::Blob(_) => return None,
            };
            Some(DeviceProperty {
                name: member_path(vector, member),
                label: member
                    .label
                    .as_deref()
                    .filter(|label| !label.is_empty())
                    .unwrap_or(&member.name)
                    .to_owned(),
                ty,
                value: if vector.permission == Some(Permission::WriteOnly) {
                    Value::Null
                } else {
                    value
                },
                writable: writable(vector, member),
                min: member.number.as_ref().and_then(|metadata| metadata.min),
                max: member.number.as_ref().and_then(|metadata| metadata.max),
                step: member.number.as_ref().and_then(|metadata| metadata.step),
                choices: None,
                unit: None,
            })
        })
        .collect()
}

/// Validates all requested values and groups them into INDI vector writes.
pub fn plan_writes(
    store: &PropertyStore,
    device: &str,
    changes: &Map<String, Value>,
) -> Result<Vec<VectorWrite>, PropertyPatchError> {
    let available = members(store, device)
        .map(|(vector, member)| (member_path(vector, member), (vector, member)))
        .collect::<BTreeMap<_, _>>();
    let mut writes = BTreeMap::<&str, (&VectorDefinition, VectorWrite)>::new();
    for (name, value) in changes {
        let (vector, member) = available
            .get(name)
            .ok_or_else(|| PropertyPatchError::Unknown(name.clone()))?;
        if !writable(vector, member) {
            return Err(PropertyPatchError::ReadOnly(name.clone()));
        }
        let value = match &member.value {
            MemberValue::Number(_) => value
                .as_f64()
                .filter(|value| {
                    value.is_finite()
                        && member.number.as_ref().is_none_or(|metadata| {
                            metadata.min.is_none_or(|min| *value >= min)
                                && metadata.max.is_none_or(|max| *value <= max)
                        })
                })
                .map(MemberValue::Number),
            MemberValue::Switch(_) => value.as_bool().map(MemberValue::Switch),
            MemberValue::Text(_) => value
                .as_str()
                .map(|text| MemberValue::Text(text.to_owned())),
            MemberValue::Light(_) | MemberValue::Blob(_) => None,
        }
        .ok_or_else(|| PropertyPatchError::InvalidValue(name.clone()))?;
        writes
            .entry(&vector.key.name)
            .or_insert_with(|| {
                (
                    vector,
                    VectorWrite {
                        key: vector.key.clone(),
                        values: Vec::new(),
                    },
                )
            })
            .1
            .values
            .push((member.name.clone(), value));
    }
    writes
        .into_values()
        .map(|(vector, write)| {
            PreparedWrite::new(vector, write.values.iter().cloned()).map_err(|source| {
                PropertyPatchError::InvalidVector {
                    name: vector.key.name.clone(),
                    source,
                }
            })?;
            Ok(write)
        })
        .collect()
}

fn members<'a, 'b>(
    store: &'a PropertyStore,
    device: &'b str,
) -> impl Iterator<Item = (&'a VectorDefinition, &'a MemberDefinition)> + use<'a, 'b> {
    store
        .iter()
        .filter(move |vector| vector.key.device == device)
        .flat_map(|vector| vector.members.iter().map(move |member| (vector, member)))
}

pub(crate) fn member_path(vector: &VectorDefinition, member: &MemberDefinition) -> String {
    let escape = |name: &str| name.replace('%', "%25").replace('/', "%2F");
    format!("{}/{}", escape(&vector.key.name), escape(&member.name))
}

fn writable(vector: &VectorDefinition, member: &MemberDefinition) -> bool {
    matches!(
        vector.permission,
        Some(Permission::ReadWrite | Permission::WriteOnly)
    ) && !matches!(member.value, MemberValue::Light(_) | MemberValue::Blob(_))
}

fn state_name(value: PropertyState) -> &'static str {
    match value {
        PropertyState::Idle => "Idle",
        PropertyState::Ok => "Ok",
        PropertyState::Busy => "Busy",
        PropertyState::Alert => "Alert",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{ServerMessage, decode};

    #[test]
    fn projects_stable_keys_and_validates_all_writes() {
        let mut store = PropertyStore::new();
        for wire in [
            br#"<defNumberVector device="Camera" name="IMAGE/GAIN" perm="rw"><defNumber name="current%" label="Gain" min="0" max="100" step="1">25</defNumber></defNumberVector>"#.as_slice(),
            br#"<defTextVector device="Camera" name="SECRET" perm="wo"><defText name="TOKEN">hidden</defText></defTextVector>"#,
            br#"<defSwitchVector device="Camera" name="MODE" perm="rw" rule="OneOfMany"><defSwitch name="A">On</defSwitch><defSwitch name="B">Off</defSwitch></defSwitchVector>"#,
        ] {
            let ServerMessage::Define(definition) = decode(wire, 0).unwrap() else { panic!("expected definition") };
            store.define(definition);
        }
        let projected = properties(&store, "Camera");
        let gain = &projected[0];
        assert_eq!(gain.name, "IMAGE%2FGAIN/current%25");
        assert_eq!(gain.label, "Gain");
        assert_eq!(gain.min, Some(0.0));
        assert_eq!(projected[3].value, Value::Null);

        let mut changes = Map::from_iter([(gain.name.clone(), Value::from(50))]);
        assert_eq!(
            plan_writes(&store, "Camera", &changes).unwrap()[0].values,
            [("current%".into(), MemberValue::Number(50.0))]
        );
        changes.insert(gain.name.clone(), Value::from(101));
        assert!(matches!(
            plan_writes(&store, "Camera", &changes),
            Err(PropertyPatchError::InvalidValue(_))
        ));
        let switches = Map::from_iter([
            ("MODE/A".into(), Value::Bool(true)),
            ("MODE/B".into(), Value::Bool(true)),
        ]);
        assert!(matches!(
            plan_writes(&store, "Camera", &switches),
            Err(PropertyPatchError::InvalidVector { .. })
        ));
    }
}
