// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Further instances on the same computer and the setup of their group.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::coord::OnLeaderLostDto;
use crate::{DeviceKindDto, InstanceRole, PairedClientDto};

/// What an instance of this computer is doing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum LocalInstanceState {
    /// Not running.
    #[default]
    Stopped,
    /// Started, but not reachable yet.
    Starting,
    /// Running and reachable.
    Running,
    /// Shutting down.
    Stopping,
    /// Ended on its own and was given up; `error` says why.
    Failed,
}

/// One instance on this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the wire format"
)]
pub struct LocalInstanceDto {
    /// Name of the instance.
    pub name: String,
    /// Port of its API.
    pub port: u16,
    /// What it is doing.
    pub state: LocalInstanceState,
    /// The instance that starts and stops the others. It cannot be stopped or removed here.
    pub main: bool,
    /// The instance that answers this request.
    pub current: bool,
    /// The main instance starts and stops it. An instance started in another way, for example by
    /// a service of its own, is only listed.
    pub managed: bool,
    /// It exposes, guides or runs a task.
    pub busy: bool,
    /// Role in its group.
    pub role: InstanceRole,
    /// Name of its group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    /// Why it does not run, in the words of the program.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// `GET /system/instances`: the instances on this computer, the main one first.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstancesDto {
    /// This daemon can start further instances.
    pub supported: bool,
    /// The instances.
    pub instances: Vec<LocalInstanceDto>,
}

/// `POST /system/instances`: create an instance and start it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateInstanceRequest {
    /// Name of the instance: 1 to 32 lower-case letters, digits and `-`.
    pub name: String,
}

/// `POST /system/instances/{name}/access`: ask for the way into another instance.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstanceAccessRequest {
    /// Name of the asking device, shown in the list of signed-in devices.
    pub client_name: String,
}

/// `GET /system/instance-devices`: which device belongs to which instance on this computer, from
/// the active profile of each, connected or not.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstanceDevicesDto {
    /// The instances in the order of `GET /system/instances`.
    pub instances: Vec<DevicesOfInstanceDto>,
}

/// The devices one instance is set up for.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct DevicesOfInstanceDto {
    /// Name of the instance.
    pub instance: String,
    /// Its settings could be read. Without them `devices` is empty.
    pub known: bool,
    /// `PUT /system/instances/{name}/devices/{kind}` can change its devices.
    pub assignable: bool,
    /// Name of its active profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// The slots with a chosen device.
    pub devices: Vec<AssignedDeviceDto>,
}

/// A device an instance is set up for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AssignedDeviceDto {
    /// Its slot.
    pub kind: DeviceKindDto,
    /// Id of the device.
    pub device_id: String,
    /// The user's own name for it, else the name of the driver when a search has found it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// It is connected.
    pub connected: bool,
    /// Other instances that are set up for the same hardware. Only one can connect it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shared_with: Vec<String>,
}

/// `PUT /system/instances/{name}/devices/{kind}`: choose the device of a slot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssignDeviceRequest {
    /// Id of the device, `null` for none.
    pub device_id: Option<String>,
}

/// The way into another instance on the same computer.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct InstanceAccessDto {
    /// Port of its API. The computer is the one that answered.
    pub port: u16,
    /// Credential for it. Missing for an instance the main one did not start: sign in there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<PairedClientDto>,
}

/// `?force=` of the requests that stop or restart an instance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InterruptQuery {
    /// Also interrupt an instance that is working.
    #[serde(default)]
    pub force: bool,
}

/// Where the group of an instance is configured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum GroupSource {
    /// No group.
    #[default]
    None,
    /// `[peers]` in `ferroskyd.toml`.
    File,
    /// This API. It takes precedence over the file.
    Api,
}

/// The rules of a group a user chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupRulesDto {
    /// Longest wait for the exposure of another instance before a dither, in seconds (0 to 3600).
    pub max_wait_s: u32,
    /// What followers do when the leader does not answer.
    pub on_leader_lost: OnLeaderLostDto,
    /// Followers take over the target of the leader.
    pub follow_target: bool,
    /// The sequences of the followers start and stop with that of the leader.
    pub follow_group_sequence: bool,
}

/// An instance that belongs to a group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupMemberDto {
    /// Its name in the group.
    pub name: String,
    /// It runs on another computer.
    pub remote: bool,
}

/// `GET /system/group`: the group this instance is set up for. `GET /coordination` tells how the
/// group is doing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupSetupDto {
    /// Where the group is configured.
    pub source: GroupSource,
    /// Name of the group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Role of this instance.
    pub role: InstanceRole,
    /// Address of the leader (followers only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leader_url: Option<String>,
    /// The followers the leader expects (leader only).
    pub followers: Vec<GroupMemberDto>,
    /// The rules.
    pub rules: GroupRulesDto,
}

/// `PUT /system/group`: form a group of instances on this computer, or change it. Instances that
/// belonged to it and are not named any more leave it. The instances restart.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupRequest {
    /// Name of the group: 1 to 32 lower-case letters, digits and `-`.
    pub name: String,
    /// The instance on this computer that owns the mount and the guider.
    pub leader: String,
    /// The other instances on this computer.
    pub followers: Vec<String>,
    /// Names of the members on other computers that stay in the group.
    #[serde(default)]
    pub remote: Vec<String>,
    /// The rules.
    pub rules: GroupRulesDto,
}

/// `POST /system/group/invitations`: let an instance on another computer join (leader only).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupInviteRequest {
    /// Name the instance gets in the group. A second invitation replaces the first one.
    pub name: String,
}

/// An invitation into a group.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct GroupInvitationDto {
    /// Name of the instance in the group.
    pub name: String,
    /// The code for the other computer. It contains a key: treat it like a password.
    pub code: String,
}

/// `POST /system/group/join`: join the group of another computer. This instance restarts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupJoinRequest {
    /// The code from the leader.
    pub code: String,
}
