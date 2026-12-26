// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_indi::property::{
    MemberValue, Permission, PropertyState, SwitchRule, VectorDefinition, VectorKind,
};
use ferrosky_proto::{IndiMemberDto, IndiScalarDto, IndiVectorDto};

pub(crate) mod catalogue;
pub(crate) mod server;

pub(crate) fn vector(definition: &VectorDefinition) -> IndiVectorDto {
    let members = definition
        .members
        .iter()
        .map(|member| {
            let number = member.number.as_ref();
            let mut format = number.and_then(|metadata| metadata.format.clone());
            let mut bytes = None;
            let value = match &member.value {
                MemberValue::Number(value) => {
                    value.is_finite().then_some(IndiScalarDto::Number(*value))
                }
                MemberValue::Switch(value) => Some(IndiScalarDto::Switch(*value)),
                MemberValue::Text(value) => Some(IndiScalarDto::Text(value.clone())),
                MemberValue::Light(value) => Some(IndiScalarDto::Text(state(*value).to_owned())),
                MemberValue::Blob(metadata) => {
                    format.clone_from(&metadata.format);
                    bytes = metadata.size;
                    None
                }
            };
            IndiMemberDto {
                name: member.name.clone(),
                label: member.label.clone(),
                value: if definition.permission == Some(Permission::WriteOnly) {
                    None
                } else {
                    value
                },
                format,
                min: number.and_then(|metadata| metadata.min),
                max: number.and_then(|metadata| metadata.max),
                step: number.and_then(|metadata| metadata.step),
                bytes,
            }
        })
        .collect();
    IndiVectorDto {
        device: definition.key.device.clone(),
        name: definition.key.name.clone(),
        label: definition.label.clone(),
        group: definition.group.clone(),
        kind: match definition.kind {
            VectorKind::Number => "number",
            VectorKind::Switch => "switch",
            VectorKind::Text => "text",
            VectorKind::Light => "light",
            VectorKind::Blob => "blob",
        }
        .to_owned(),
        state: state(definition.state).to_owned(),
        permission: definition.permission.map(|permission| {
            match permission {
                Permission::ReadOnly => "ro",
                Permission::WriteOnly => "wo",
                Permission::ReadWrite => "rw",
            }
            .to_owned()
        }),
        rule: definition.rule.map(|rule| {
            match rule {
                SwitchRule::OneOfMany => "OneOfMany",
                SwitchRule::AtMostOne => "AtMostOne",
                SwitchRule::AnyOfMany => "AnyOfMany",
            }
            .to_owned()
        }),
        timeout: definition.timeout,
        timestamp: definition.timestamp.clone(),
        members,
    }
}

fn state(state: PropertyState) -> &'static str {
    match state {
        PropertyState::Idle => "Idle",
        PropertyState::Ok => "Ok",
        PropertyState::Busy => "Busy",
        PropertyState::Alert => "Alert",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_indi::protocol::{ServerMessage, decode};

    fn definition(xml: &[u8]) -> VectorDefinition {
        let ServerMessage::Define(definition) = decode(xml, 0).unwrap() else {
            panic!("expected a definition")
        };
        definition
    }

    #[test]
    fn hides_write_only_values_and_preserves_metadata() {
        let secret = definition(br#"<defTextVector device="Rig" name="TOKEN" perm="wo"><defText name="VALUE">secret</defText></defTextVector>"#);
        assert_eq!(vector(&secret).members[0].value, None);
        let gain = definition(br#"<defNumberVector device="Rig" name="GAIN" perm="rw" state="Ok"><defNumber name="VALUE" max="100" step="1">25</defNumber></defNumberVector>"#);
        let gain = vector(&gain);
        assert_eq!(gain.state, "Ok");
        assert_eq!(gain.members[0].max, Some(100.0));
        assert_eq!(gain.members[0].value, Some(IndiScalarDto::Number(25.0)));
    }
}
