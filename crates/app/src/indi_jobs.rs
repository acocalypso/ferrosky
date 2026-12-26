// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! INDI configuration and lifecycle commands exposed to API transports.

use ferrosky_core::error::DeviceResult;
use ferrosky_profile::ProfileError;
use ferrosky_proto::{IndiDriverDto, IndiServerConfigDto, IndiServerDto};
use serde_json::Value;

use crate::indi;

use super::{
    CoreHandle, DeviceKind, ErrorKind, IndiServerAction, JobError, JobSnapshot, Preemption,
    ProfileEvent, ResourceId, dev, failed, slot_name,
};

impl CoreHandle {
    /// Read the local distribution's INDI driver catalogue.
    ///
    /// # Errors
    /// Returns a driver catalogue error if the installed files cannot be read.
    pub async fn indi_drivers(&self) -> DeviceResult<Vec<IndiDriverDto>> {
        Ok(indi::catalogue::drivers()
            .await?
            .into_iter()
            .map(|driver| driver.dto)
            .collect())
    }

    /// Return the active profile's desired endpoint and the daemon's live INDI status.
    pub async fn indi_server(&self) -> IndiServerDto {
        let profile = self.0.profiles.active();
        self.0
            .indi
            .status(profile.settings.indi_server.as_ref())
            .await
    }

    /// Save the INDI server and driver selection in the active profile.
    ///
    /// # Errors
    /// Returns a validation or persistence error. An existing session keeps running with the
    /// endpoint and drivers it previously opened.
    pub async fn configure_indi_server(
        &self,
        value: IndiServerConfigDto,
    ) -> Result<IndiServerDto, ProfileError> {
        let profiles = self.0.profiles.clone();
        let id = profiles.active().id;
        let configured = indi::server::settings(value);
        tokio::task::spawn_blocking(move || {
            profiles.update_settings(id, |settings| settings.indi_server = Some(configured))
        })
        .await
        .map_err(|error| ProfileError::Io(std::io::Error::other(error)))??;
        self.emit_profile(ProfileEvent::SettingsChanged {
            id,
            pointers: vec!["/indiServer".to_owned()],
        });
        Ok(self.indi_server().await)
    }

    /// Queue a server transition and reserve equipment while connections change.
    ///
    /// # Errors
    /// Returns a conflict if a job holds an equipment resource.
    pub fn indi_server_job(&self, action: IndiServerAction) -> Result<JobSnapshot, JobError> {
        let profile = self.0.profiles.active();
        let resources = DeviceKind::ALL
            .into_iter()
            .map(|kind| ResourceId(slot_name(kind)))
            .collect();
        self.run_job(
            "indi.server",
            resources,
            Preemption::Never,
            move |core, ctx| async move {
                if core.0.profiles.active().id != profile.id {
                    return Err(failed(ErrorKind::Conflict, "the active profile changed"));
                }
                dev(core
                    .0
                    .indi
                    .transition(
                        action,
                        profile.settings.indi_server.as_ref(),
                        &core.0.equipment,
                        &ctx.token,
                    )
                    .await)?;
                Ok(Value::Null)
            },
        )
    }
}
