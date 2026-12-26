// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use std::sync::Arc;

use ferrosky_core::CancellationToken;
use ferrosky_guiding::phd2::methods::rpc_response;
use ferrosky_guiding::phd2::{Phd2Guider, Phd2GuiderConfig};
use ferrosky_guiding::{GuiderError, GuiderSource};
use ferrosky_profile::Phd2Settings;
use ferrosky_proto::{
    Phd2AlgoParamsDto, Phd2Axis, Phd2CalibrationDataDto, Phd2CalibrationTarget, Phd2ConnectRequest,
    Phd2ConnectionDto, Phd2EquipmentDto, Phd2ProfileSelectRequest, Phd2ProfilesDto, Phd2RpcRequest,
    Phd2RpcResponse, Phd2StarImageDto,
};

use super::{Backend, GuiderService, invalid};

pub(super) fn config(settings: &Phd2Settings) -> Phd2GuiderConfig {
    Phd2GuiderConfig {
        host: settings.host.clone(),
        port: settings.port,
        instance: settings.instance,
        exe_path: settings.exe_path.as_ref().map(Into::into),
        profile: settings.profile.clone(),
        auto_launch: settings.auto_launch,
        ..Phd2GuiderConfig::default()
    }
}

impl GuiderService {
    fn phd2(&self) -> Result<Arc<Phd2Guider>, GuiderError> {
        match self.backend()? {
            Backend::Phd2(guider) => Ok(guider),
            _ => Err(GuiderError::NotConnected),
        }
    }

    pub(super) async fn prepare_phd2(
        &self,
        cfg: Phd2GuiderConfig,
    ) -> Result<Arc<Phd2Guider>, GuiderError> {
        let detached = self.inner.detached_phd2.lock().take();
        if let Some(guider) = detached {
            let old = guider.config();
            if old.host == cfg.host && old.instance_port() == cfg.instance_port() {
                guider.set_config(cfg);
                return Ok(guider);
            }
            guider.disconnect_with(true).await?;
        }
        Ok(Arc::new(Phd2Guider::new(cfg)))
    }

    /// PHD2 server and equipment connection state.
    pub fn phd2_connection(&self) -> Result<Phd2ConnectionDto, GuiderError> {
        if let Ok(phd2) = self.phd2() {
            return Ok(phd2.connection_info());
        }
        if let Some(detached) = self.inner.detached_phd2.lock().as_ref() {
            return Ok(detached.connection_info());
        }
        let profile = self.deps()?.profiles.active();
        let settings = &profile.settings.guiding.phd2;
        Ok(Phd2ConnectionDto {
            host: settings.host.clone(),
            port: settings.instance_port(),
            instance: settings.instance,
            ..Phd2ConnectionDto::default()
        })
    }

    /// Connect to PHD2, optionally launching a local instance.
    pub async fn phd2_connect(
        &self,
        request: Phd2ConnectRequest,
        ct: CancellationToken,
    ) -> Result<Phd2ConnectionDto, GuiderError> {
        let deps = self.deps()?;
        let _transition = self.transition(&ct).await?;
        let profile = deps.profiles.active();
        let mut cfg = config(&profile.settings.guiding.phd2);
        if let Some(host) = request.host {
            cfg.host = host;
        }
        cfg.port = request.port.unwrap_or(cfg.port);
        cfg.instance = request.instance.unwrap_or(cfg.instance);
        cfg.auto_launch = request.launch.unwrap_or(cfg.auto_launch);
        if cfg.host.trim().is_empty()
            || cfg.port == 0
            || !(1..=32).contains(&cfg.instance)
            || u32::from(cfg.port) + cfg.instance - 1 > u32::from(u16::MAX)
        {
            return Err(invalid("invalid PHD2 host, port, or instance"));
        }
        if self.matches_session(GuiderSource::Phd2, profile.id, Some(&cfg)) {
            return self.phd2_connection();
        }
        self.disconnect_active(false).await?;
        let phd2 = self.prepare_phd2(cfg).await?;
        self.connect_backend(Backend::Phd2(phd2.clone()), profile.id, &ct)
            .await?;
        Ok(phd2.connection_info())
    }

    /// Disconnect from PHD2 and optionally shut down a process started by Ferrosky.
    pub async fn phd2_disconnect(&self, shutdown: bool) -> Result<(), GuiderError> {
        let _transition = self.inner.transition.lock().await;
        if self.phd2().is_ok() {
            return self.disconnect_active(shutdown).await;
        }
        let detached = shutdown
            .then(|| self.inner.detached_phd2.lock().take())
            .flatten();
        if let Some(phd2) = detached {
            phd2.disconnect_with(true).await?;
        }
        Ok(())
    }

    /// Read the PHD2 equipment profiles and active profile.
    pub async fn phd2_profiles(&self) -> Result<Phd2ProfilesDto, GuiderError> {
        let phd2 = self.phd2()?;
        let (profiles, selected) = phd2.refresh_profiles().await?;
        Ok(Phd2ProfilesDto {
            profiles: profiles.into_iter().map(Into::into).collect(),
            selected: Some(selected.into()),
        })
    }

    /// Select a PHD2 profile by ID or name.
    pub async fn phd2_select_profile(
        &self,
        request: Phd2ProfileSelectRequest,
    ) -> Result<Phd2ProfilesDto, GuiderError> {
        let key = match (request.id, request.name) {
            (Some(id), None) => id.to_string(),
            (None, Some(name)) if !name.trim().is_empty() => name,
            _ => return Err(invalid("provide one PHD2 profile ID or name")),
        };
        let phd2 = self.phd2()?;
        phd2.select_profile(&key).await?;
        let (profiles, selected) = phd2.profiles();
        Ok(Phd2ProfilesDto {
            profiles: profiles.into_iter().map(Into::into).collect(),
            selected: selected.map(Into::into),
        })
    }

    /// Read the PHD2 equipment and connection state.
    pub async fn phd2_equipment(&self) -> Result<Phd2EquipmentDto, GuiderError> {
        let phd2 = self.phd2()?;
        let client = phd2.client();
        let connected = client.get_connected().await?;
        Ok(client.get_current_equipment().await?.into_dto(connected))
    }

    /// Connect or disconnect PHD2's equipment.
    pub async fn phd2_set_equipment_connected(
        &self,
        connected: bool,
    ) -> Result<Phd2EquipmentDto, GuiderError> {
        let phd2 = self.phd2()?;
        phd2.set_equipment_connected(connected).await?;
        let client = phd2.client();
        let connected = client.get_connected().await?;
        Ok(client.get_current_equipment().await?.into_dto(connected))
    }

    /// Read the algorithm and parameters for one PHD2 guide axis.
    pub async fn phd2_algo_params(&self, axis: Phd2Axis) -> Result<Phd2AlgoParamsDto, GuiderError> {
        Ok(self.phd2()?.client().algo_params(axis).await?)
    }

    /// Change one PHD2 algorithm parameter and read back the resulting parameters.
    pub async fn phd2_set_algo_param(
        &self,
        axis: Phd2Axis,
        name: String,
        value: f64,
    ) -> Result<Phd2AlgoParamsDto, GuiderError> {
        if name.trim().is_empty() || !value.is_finite() {
            return Err(invalid("invalid PHD2 algorithm parameter"));
        }
        let phd2 = self.phd2()?;
        phd2.client().set_algo_param(axis, &name, value).await?;
        Ok(phd2.client().algo_params(axis).await?)
    }

    /// Read PHD2 calibration data for the mount or adaptive optics.
    pub async fn phd2_calibration(
        &self,
        which: Phd2CalibrationTarget,
    ) -> Result<Phd2CalibrationDataDto, GuiderError> {
        let phd2 = self.phd2()?;
        let client = phd2.client();
        let data = client.get_calibration_data(which).await?;
        let calibrated = client.get_calibrated().await?;
        Ok(data.into_dto(calibrated))
    }

    /// Get PHD2's guide star image.
    pub async fn phd2_star_image(&self, size: u32) -> Result<Phd2StarImageDto, GuiderError> {
        super::monitor::validate_crop(size)?;
        Ok(self
            .phd2()?
            .client()
            .get_star_image(Some(size))
            .await?
            .into())
    }

    /// Forward a JSON-RPC request to the active PHD2 connection.
    pub async fn phd2_rpc(&self, request: Phd2RpcRequest) -> Result<Phd2RpcResponse, GuiderError> {
        if request.method.trim().is_empty() {
            return Err(invalid("PHD2 RPC method must not be empty"));
        }
        Ok(rpc_response(
            self.phd2()?
                .client()
                .rpc(
                    &request.method,
                    request
                        .params
                        .map_or(serde_json::Value::Null, |params| params.0),
                )
                .await,
        ))
    }
}
