// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2025-2026 Nico Trost <nico.trost57@gmail.com> and the PI.N.S. contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Protocol/INDIProperty.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Protocol/INDISnapshot.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Enums/PropertyStateEnum.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Enums/PropertyPermissionEnum.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Enums/PropertyRuleEnum.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/Protocol/INDIProtocolParser.cs
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.INDI/INDIClient.cs

//! Typed control properties and their latest values, applied in wire order.

use std::collections::BTreeMap;

/// Type of an INDI property vector and its members.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VectorKind {
    /// Numeric values.
    Number,
    /// On/off controls.
    Switch,
    /// Text values.
    Text,
    /// Status indicators.
    Light,
    /// Binary large objects.
    Blob,
}

/// Driver-reported state of a vector or light member.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PropertyState {
    /// No operation is active.
    #[default]
    Idle,
    /// The property is operating normally.
    Ok,
    /// An operation is in progress.
    Busy,
    /// The driver reported an error or other exceptional condition.
    Alert,
}

/// Client access allowed by the driver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    /// The client may read the property.
    ReadOnly,
    /// The client may write the property.
    WriteOnly,
    /// The client may read and write the property.
    ReadWrite,
}

/// Selection constraint declared for a switch vector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchRule {
    /// Exactly one switch may be on.
    OneOfMany,
    /// Zero or one switches may be on.
    AtMostOne,
    /// Any number of switches may be on.
    AnyOfMany,
}

/// Device and property names identify a vector on one INDI connection.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PropertyKey {
    /// Device name on the connection.
    pub device: String,
    /// Vector name within the device.
    pub name: String,
}

/// Driver-supplied numeric constraints and display format.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NumberMetadata {
    /// INDI display format string, if supplied.
    pub format: Option<String>,
    /// Lower bound, if supplied.
    pub min: Option<f64>,
    /// Upper bound, if supplied.
    pub max: Option<f64>,
    /// Suggested step, if supplied.
    pub step: Option<f64>,
}

impl NumberMetadata {
    /// Drops constraints that do not constrain anything.
    ///
    /// INDI clients ignore the limits when the minimum equals the maximum, and a step of zero.
    fn normalize(&mut self) {
        self.min = self.min.filter(|min| min.is_finite());
        self.max = self.max.filter(|max| max.is_finite());
        self.step = self.step.filter(|step| step.is_finite() && *step != 0.0);
        if self.min.is_some() && self.min.partial_cmp(&self.max) == Some(std::cmp::Ordering::Equal)
        {
            self.min = None;
            self.max = None;
        }
    }
}

/// BLOB information available to control clients.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlobMetadata {
    /// Driver-supplied format or suffix, if available.
    pub format: Option<String>,
    /// Driver-declared byte count before transport encoding, if available.
    pub size: Option<usize>,
}

/// A single vector member's value.
#[derive(Clone, Debug, PartialEq)]
pub enum MemberValue {
    /// Numeric value.
    Number(f64),
    /// Whether a switch is on.
    Switch(bool),
    /// Text value.
    Text(String),
    /// State of a light.
    Light(PropertyState),
    /// BLOB metadata. The payload travels separately from the control properties.
    Blob(BlobMetadata),
}

impl MemberValue {
    /// Returns the corresponding vector kind.
    #[must_use]
    pub const fn kind(&self) -> VectorKind {
        match self {
            Self::Number(_) => VectorKind::Number,
            Self::Switch(_) => VectorKind::Switch,
            Self::Text(_) => VectorKind::Text,
            Self::Light(_) => VectorKind::Light,
            Self::Blob(_) => VectorKind::Blob,
        }
    }
}

/// An advertised member and its current value.
#[derive(Clone, Debug, PartialEq)]
pub struct MemberDefinition {
    /// Member name within the vector.
    pub name: String,
    /// Display label, if supplied.
    pub label: Option<String>,
    /// Current value.
    pub value: MemberValue,
    /// Constraints for a numeric member, if supplied.
    pub number: Option<NumberMetadata>,
}

/// A vector advertised by the driver with its current state and values.
#[derive(Clone, Debug, PartialEq)]
pub struct VectorDefinition {
    /// Device and vector names.
    pub key: PropertyKey,
    /// Member type.
    pub kind: VectorKind,
    /// Display label, if supplied.
    pub label: Option<String>,
    /// Display group, if supplied.
    pub group: Option<String>,
    /// Current state.
    pub state: PropertyState,
    /// Client access declared by the driver, if applicable.
    pub permission: Option<Permission>,
    /// Selection rule for a switch vector, if supplied.
    pub rule: Option<SwitchRule>,
    /// Driver-provided timeout in seconds, if supplied.
    pub timeout: Option<f64>,
    /// Driver-provided timestamp, if supplied.
    pub timestamp: Option<String>,
    /// Advertised members in their definition order.
    pub members: Vec<MemberDefinition>,
}

/// A member changed by a driver update.
#[derive(Clone, Debug, PartialEq)]
pub struct MemberUpdate {
    /// Member name within the vector.
    pub name: String,
    /// New value.
    pub value: MemberValue,
    /// Numeric limits supplied with the new value.
    pub number: Option<NumberMetadata>,
}

/// A driver update carrying the changed state, metadata or values of a vector.
#[derive(Clone, Debug, PartialEq)]
pub struct VectorUpdate {
    /// Device and vector names.
    pub key: PropertyKey,
    /// Member type.
    pub kind: VectorKind,
    /// Reported state, if supplied.
    pub state: Option<PropertyState>,
    /// Reported timeout in seconds, if supplied.
    pub timeout: Option<f64>,
    /// Reported timestamp, if supplied.
    pub timestamp: Option<String>,
    /// Members present in the update.
    pub members: Vec<MemberUpdate>,
}

/// Current properties of one INDI server connection.
///
/// Feed the store definitions, updates and deletions in the order they arrive on the
/// connection. Retain a separate store for each server.
#[derive(Debug, Default)]
pub struct PropertyStore {
    devices: BTreeMap<String, BTreeMap<String, VectorDefinition>>,
}

impl PropertyStore {
    /// Creates an empty store.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            devices: BTreeMap::new(),
        }
    }

    /// Adds or replaces a vector definition.
    ///
    /// Equal limits and a zero step mean "not limited" in INDI and are stored as absent.
    pub fn define(&mut self, mut definition: VectorDefinition) {
        for number in definition
            .members
            .iter_mut()
            .filter_map(|member| member.number.as_mut())
        {
            number.normalize();
        }
        self.devices
            .entry(definition.key.device.clone())
            .or_default()
            .insert(definition.key.name.clone(), definition);
    }

    /// Applies an update if the driver advertised the vector and its kind matches.
    ///
    /// Missing attributes and members keep their previous values. BLOB updates can introduce
    /// new members. Other updates only affect advertised members.
    /// Returns whether the update matched a defined vector.
    pub fn update(&mut self, update: VectorUpdate) -> bool {
        let Some(vector) = self
            .devices
            .get_mut(&update.key.device)
            .and_then(|vectors| vectors.get_mut(&update.key.name))
            .filter(|vector| vector.kind == update.kind)
        else {
            return false;
        };

        vector.state = update.state.unwrap_or(vector.state);
        vector.timeout = update.timeout.or(vector.timeout);
        if update.timestamp.is_some() {
            vector.timestamp = update.timestamp;
        }

        for change in update.members {
            if change.value.kind() != vector.kind {
                continue;
            }
            if let Some(member) = vector
                .members
                .iter_mut()
                .find(|member| member.name == change.name && member.value.kind() == vector.kind)
            {
                match (&mut member.value, change.value) {
                    (MemberValue::Blob(previous), MemberValue::Blob(new)) => {
                        if new.format.is_some() {
                            previous.format = new.format;
                        }
                        previous.size = new.size.or(previous.size);
                    }
                    (previous, new) => *previous = new,
                }
                if let Some(number) = change.number {
                    let previous = member.number.get_or_insert_default();
                    if number.format.is_some() {
                        previous.format = number.format;
                    }
                    previous.min = number.min.or(previous.min);
                    previous.max = number.max.or(previous.max);
                    previous.step = number.step.or(previous.step);
                    previous.normalize();
                }
            } else if vector.kind == VectorKind::Blob {
                vector.members.push(MemberDefinition {
                    name: change.name,
                    label: None,
                    value: change.value,
                    number: None,
                });
            }
        }
        true
    }

    /// Removes one named vector or every vector on the device when the name is absent.
    ///
    /// Returns whether the deletion removed a stored vector.
    pub fn delete(&mut self, device: &str, name: Option<&str>) -> bool {
        let Some(name) = name else {
            return self.devices.remove(device).is_some();
        };
        let Some(vectors) = self.devices.get_mut(device) else {
            return false;
        };

        let removed = vectors.remove(name).is_some();
        if vectors.is_empty() {
            self.devices.remove(device);
        }
        removed
    }

    /// Looks up the current vector by device and name.
    #[must_use]
    pub fn get(&self, device: &str, name: &str) -> Option<&VectorDefinition> {
        self.devices.get(device)?.get(name)
    }

    /// Iterates through current vectors in ascending device and property name order.
    pub fn iter(&self) -> impl Iterator<Item = &VectorDefinition> {
        self.devices.values().flat_map(BTreeMap::values)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number_member(name: &str, value: f64) -> MemberDefinition {
        MemberDefinition {
            name: name.into(),
            label: Some("Coordinate".into()),
            value: MemberValue::Number(value),
            number: Some(NumberMetadata {
                format: Some("%g".into()),
                min: Some(0.0),
                max: Some(100.0),
                step: Some(1.0),
            }),
        }
    }

    fn definition(device: &str, name: &str) -> VectorDefinition {
        VectorDefinition {
            key: PropertyKey {
                device: device.into(),
                name: name.into(),
            },
            kind: VectorKind::Number,
            label: Some("Position".into()),
            group: Some("Controls".into()),
            state: PropertyState::Idle,
            permission: Some(Permission::ReadWrite),
            rule: None,
            timeout: Some(30.0),
            timestamp: Some("2026-11-19T02:18:00".into()),
            members: vec![number_member("Y", 20.0), number_member("X", 10.0)],
        }
    }

    #[test]
    fn partial_updates_preserve_definition_and_merge_new_limits() {
        let mut store = PropertyStore::new();
        let mut expected = definition("Mount", "POSITION");
        let key = expected.key.clone();
        store.define(expected.clone());

        assert!(store.update(VectorUpdate {
            key,
            kind: VectorKind::Number,
            state: Some(PropertyState::Busy),
            timeout: None,
            timestamp: None,
            members: vec![
                MemberUpdate {
                    name: "X".into(),
                    value: MemberValue::Number(50.0),
                    number: Some(NumberMetadata {
                        max: Some(150.0),
                        ..NumberMetadata::default()
                    }),
                },
                MemberUpdate {
                    name: "Z".into(),
                    value: MemberValue::Number(70.0),
                    number: None,
                },
            ],
        }));

        expected.state = PropertyState::Busy;
        expected.members[1].value = MemberValue::Number(50.0);
        expected.members[1].number.as_mut().unwrap().max = Some(150.0);
        assert_eq!(store.get("Mount", "POSITION"), Some(&expected));
    }

    #[test]
    fn equal_limits_and_a_zero_step_do_not_constrain_a_number() {
        let mut store = PropertyStore::new();
        let mut open = definition("Camera", "GAIN");
        let limits = |min, max, step| {
            Some(NumberMetadata {
                format: None,
                min: Some(min),
                max: Some(max),
                step: Some(step),
            })
        };
        open.members.truncate(1);
        open.members[0].number = limits(0.0, 0.0, 0.0);
        let key = open.key.clone();
        store.define(open);
        let current = |store: &PropertyStore| {
            let number = store.get("Camera", "GAIN").unwrap().members[0]
                .number
                .clone()
                .unwrap();
            (number.min, number.max, number.step)
        };
        assert_eq!(current(&store), (None, None, None));

        for (min, max, step, expected) in [
            (0.0, 100.0, 5.0, (Some(0.0), Some(100.0), Some(5.0))),
            (0.0, 0.0, 5.0, (None, None, Some(5.0))),
            (f64::NAN, 9.0, 5.0, (None, Some(9.0), Some(5.0))),
        ] {
            assert!(store.update(VectorUpdate {
                key: key.clone(),
                kind: VectorKind::Number,
                state: None,
                timeout: None,
                timestamp: None,
                members: vec![MemberUpdate {
                    name: "Y".into(),
                    value: MemberValue::Number(1.0),
                    number: limits(min, max, step),
                }],
            }));
            assert_eq!(current(&store), expected);
        }
    }

    #[test]
    fn blob_updates_keep_metadata_without_a_payload() {
        let mut store = PropertyStore::new();
        let mut expected = definition("Camera", "CCD1");
        expected.kind = VectorKind::Blob;
        expected.permission = Some(Permission::ReadOnly);
        expected.members = vec![MemberDefinition {
            name: "CCD1".into(),
            label: Some("Image".into()),
            value: MemberValue::Blob(BlobMetadata {
                format: Some(".fits".into()),
                size: None,
            }),
            number: None,
        }];
        let key = expected.key.clone();
        store.define(expected.clone());

        assert!(store.update(VectorUpdate {
            key,
            kind: VectorKind::Blob,
            state: Some(PropertyState::Ok),
            timeout: None,
            timestamp: None,
            members: vec![
                MemberUpdate {
                    name: "CCD1".into(),
                    value: MemberValue::Blob(BlobMetadata {
                        format: None,
                        size: Some(5760),
                    }),
                    number: None,
                },
                MemberUpdate {
                    name: "thumbnail".into(),
                    value: MemberValue::Blob(BlobMetadata {
                        format: Some(".jpg".into()),
                        size: Some(42),
                    }),
                    number: None,
                },
            ],
        }));

        expected.state = PropertyState::Ok;
        expected.members[0].value = MemberValue::Blob(BlobMetadata {
            format: Some(".fits".into()),
            size: Some(5760),
        });
        expected.members.push(MemberDefinition {
            name: "thumbnail".into(),
            label: None,
            value: MemberValue::Blob(BlobMetadata {
                format: Some(".jpg".into()),
                size: Some(42),
            }),
            number: None,
        });
        assert_eq!(store.get("Camera", "CCD1"), Some(&expected));
    }

    #[test]
    fn definitions_and_deletions_follow_wire_order() {
        let mut store = PropertyStore::new();
        let original = definition("Mount", "POSITION");
        let mut newer = original.clone();
        newer.members.pop();
        store.define(original.clone());
        store.define(newer.clone());
        store.define(definition("Camera", "GAIN"));
        store.define(definition("Camera", "EXPOSURE"));

        let keys: Vec<_> = store
            .iter()
            .map(|vector| vector.key.name.as_str())
            .collect();
        assert_eq!(keys, ["EXPOSURE", "GAIN", "POSITION"]);
        assert_eq!(store.get("Mount", "POSITION"), Some(&newer));
        assert!(store.delete("Camera", Some("GAIN")));
        assert!(store.get("Camera", "EXPOSURE").is_some());
        assert!(store.delete("Camera", None));
        assert_eq!(store.iter().count(), 1);
        assert!(!store.delete("Camera", None));
        assert!(!store.update(VectorUpdate {
            key: original.key.clone(),
            kind: VectorKind::Switch,
            state: Some(PropertyState::Alert),
            timeout: None,
            timestamp: None,
            members: Vec::new(),
        }));
        assert_eq!(store.get("Mount", "POSITION"), Some(&newer));
        assert!(store.delete("Mount", Some("POSITION")));
        assert!(!store.update(VectorUpdate {
            key: original.key,
            kind: VectorKind::Number,
            state: Some(PropertyState::Ok),
            timeout: None,
            timestamp: None,
            members: Vec::new(),
        }));
        assert_eq!(store.iter().count(), 0);
    }
}
