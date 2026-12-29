// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! INDI configuration and lifecycle commands exposed to API transports.

use std::collections::BTreeMap;

use ferrosky_core::error::DeviceResult;
use ferrosky_profile::ProfileError;
use ferrosky_proto::{
    IndiDriverDto, IndiServerConfigDto, IndiServerDto, IndiServerMode, IndiSetupDto,
    usb::{UsbDeviceDto, UsbDriverBackend},
};
use serde_json::Value;

use crate::indi;

use super::{
    CoreHandle, DeviceKind, ErrorKind, IndiServerAction, JobError, JobSnapshot, Preemption,
    ProfileEvent, ResourceId, dev, failed, slot_name,
};

/// The usual port of an INDI server.
const INDI_PORT: u16 = 7624;

/// Mark the drivers for `device`, unless another driver for it is installed.
fn suggest(drivers: &mut [IndiDriverDto], device: &UsbDeviceDto) {
    let other = |candidate: &ferrosky_proto::usb::UsbDriverCandidateDto| {
        candidate.installed && candidate.backend != UsbDriverBackend::Indi
    };
    if device.candidates.iter().any(other) {
        return;
    }
    for id in device.candidates.iter().filter_map(|c| c.driver.as_ref()) {
        if let Some(driver) = drivers.iter_mut().find(|driver| driver.id == *id) {
            let name = device.product.as_ref().or(device.manufacturer.as_ref());
            driver
                .suggested_for
                .push(name.unwrap_or(&driver.name).clone());
        }
    }
}

impl CoreHandle {
    /// Read the local distribution's INDI driver catalogue.
    ///
    /// # Errors
    /// Returns a driver catalogue error if the installed files cannot be read.
    pub async fn indi_drivers(&self) -> DeviceResult<Vec<IndiDriverDto>> {
        let mut drivers: Vec<_> = indi::catalogue::drivers()
            .await?
            .into_iter()
            .map(|driver| driver.dto)
            .collect();
        for device in self.usb_devices() {
            suggest(&mut drivers, &device);
        }
        Ok(drivers)
    }

    /// Return the active profile's desired endpoint and the daemon's live INDI status.
    pub async fn indi_server(&self) -> IndiServerDto {
        let profile = self.0.profiles.active();
        let mut status = self
            .0
            .indi
            .status(profile.settings.indi_server.as_ref())
            .await;
        status.setup = self.indi_setup(&status).await;
        status
    }

    async fn indi_setup(&self, status: &IndiServerDto) -> IndiSetupDto {
        let indi = self.0.indi.clone();
        let (server_installed, command) = tokio::task::spawn_blocking(move || {
            let installed = indi.program().is_some();
            let command = (!installed)
                .then(indi::catalogue::install_command)
                .flatten();
            (installed, command.map(str::to_owned))
        })
        .await
        .unwrap_or_default();
        let other_server_port =
            (!status.running && indi::server::answers(INDI_PORT).await).then_some(INDI_PORT);
        let proposal = if status.configured.is_some() {
            None
        } else if other_server_port.is_some() {
            Some(IndiServerMode::Remote)
        } else if server_installed && status.managed_supported {
            Some(IndiServerMode::Managed)
        } else {
            None
        };
        let mut drivers = Vec::new();
        if proposal == Some(IndiServerMode::Managed) {
            drivers.extend(
                self.indi_drivers()
                    .await
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|driver| driver.installed && !driver.suggested_for.is_empty())
                    .map(|driver| driver.id),
            );
        }
        IndiSetupDto {
            server_installed,
            install_command: command,
            other_server_port,
            silent_drivers: self.0.indi.silent_drivers().await,
            proposal: proposal.map(|mode| IndiServerConfigDto {
                mode,
                host: "127.0.0.1".to_owned(),
                port: INDI_PORT,
                drivers,
                ports: BTreeMap::new(),
            }),
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_proto::usb::UsbDriverCandidateDto;

    #[test]
    fn an_indi_driver_is_suggested_when_nothing_else_drives_the_device() {
        let candidate = |backend, installed, driver: Option<&str>| UsbDriverCandidateDto {
            name: "ZWO ASI".to_owned(),
            backend,
            installed,
            install: String::new(),
            install_reason: None,
            install_args: std::collections::BTreeMap::new(),
            driver: driver.map(str::to_owned),
        };
        let mut device = UsbDeviceDto {
            id: "1-2".to_owned(),
            vendor_id: 0x03c3,
            product_id: 0x585c,
            manufacturer: None,
            product: Some("ASI585MC".to_owned()),
            serial_number: None,
            candidates: vec![
                candidate(UsbDriverBackend::Native, false, None),
                candidate(UsbDriverBackend::Indi, true, Some("indi_asi_ccd")),
            ],
        };
        let mut drivers = vec![IndiDriverDto {
            id: "indi_asi_ccd".to_owned(),
            name: "ZWO CCD".to_owned(),
            family: "CCDs".to_owned(),
            manufacturer: None,
            version: None,
            installed: true,
            models: Vec::new(),
            suggested_for: Vec::new(),
        }];
        suggest(&mut drivers, &device);
        assert_eq!(drivers[0].suggested_for, ["ASI585MC"]);
        device.candidates[0].installed = true;
        drivers[0].suggested_for.clear();
        suggest(&mut drivers, &device);
        assert_eq!(drivers[0].suggested_for, Vec::<String>::new());
    }
}
