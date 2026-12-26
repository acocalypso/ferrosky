// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The imaging camera's cooling controls and recent sensor temperature.

use super::{device_card, finish_within};
use crate::i18n::tr;
use crate::theme::{
    self,
    components::{Button, Field, Readout},
};
use crate::ui_preferences::Language;
use eframe::egui;
use egui_plot::{Line, Plot};
use ferrosky_client::Client;
use ferrosky_proto::{
    CameraCapabilitiesDto, CameraStateDto, CameraStateKind, CameraStatusDto, CoolingRequest,
    WarmingRequest,
};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const MAX_SAMPLES: usize = 180;
const RAMP_TIMEOUT: Duration = Duration::from_secs(3_630);
const TARGET_RANGE: std::ops::RangeInclusive<f64> = -80.0..=40.0;

/// A control operation for the imaging camera.
pub(crate) enum Request {
    /// Apply a mode reported by this camera.
    Readout(i32),
    /// Toggle the window heater independently of sensor cooling.
    Dew(bool),
    /// Turn on the cooler and ramp to the chosen temperature.
    Cool(CoolingRequest),
    /// Ramp toward ambient and switch the cooler off.
    Warm(WarmingRequest),
}

impl Request {
    /// Dispatch the operation and wait for its daemon job to complete.
    pub(crate) async fn execute(self, client: &Client) -> Result<(), String> {
        let job = match self {
            Self::Readout(_) | Self::Dew(_) => {
                let mut patch = ferrosky_proto::CameraConfigPatch::default();
                if let Self::Readout(mode) = self {
                    patch.readout_mode = Some(mode);
                } else if let Self::Dew(on) = self {
                    patch.dew_heater_on = Some(on);
                }
                return client
                    .camera_config(&patch)
                    .await
                    .map(|_| ())
                    .map_err(|error| crate::i18n::client_error_text(&error));
            }
            Self::Cool(request) => client.camera_cooling(&request).await,
            Self::Warm(request) => client.camera_warming(&request).await,
        }
        .map_err(|error| crate::i18n::client_error_text(&error))?;
        finish_within(client, job, RAMP_TIMEOUT).await
    }
}

/// Transient state of the camera card, scoped to the connected device.
#[derive(Default)]
pub(crate) struct Panel {
    device_id: Option<String>,
    target_override: Option<f64>,
    samples: VecDeque<(Instant, f64)>,
}

/// Live column width from which the camera page uses two columns.
const TWO_COLUMNS_FROM: f32 = 640.0;

impl Panel {
    /// Append the reading from a new daemon snapshot. Repainting never creates samples.
    pub(crate) fn observe(&mut self, state: &CameraStateDto) {
        let device_id = state.device.as_ref().map(|device| device.id.as_str());
        if !state.connected || device_id != self.device_id.as_deref() {
            self.samples.clear();
            self.target_override = None;
            self.device_id = device_id.map(str::to_owned);
        }
        if let Some(temperature) = state
            .status
            .as_ref()
            .filter(|_| state.connected)
            .and_then(|status| status.temperature_c)
            .filter(|temperature| temperature.is_finite())
        {
            if self.samples.len() == MAX_SAMPLES {
                self.samples.pop_front();
            }
            self.samples.push_back((Instant::now(), temperature));
        }
    }

    /// Draw camera readings and thermal controls, returning the selected command.
    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        state: Option<&CameraStateDto>,
        language: Language,
        enabled: bool,
    ) -> Option<Request> {
        device_card(ui, state, language, |ui, caps, status| {
            let ready =
                enabled && status.state == CameraStateKind::Idle && !status.temperature_ramp.active;
            let mut mode = status.readout_mode;
            ui.add_enabled_ui(ready, |ui| {
                crate::capture::readout_selector(
                    ui,
                    language,
                    &caps.readout_modes,
                    &mut mode,
                    false,
                );
            });
            if !ready && !caps.readout_modes.is_empty() {
                ui.weak(language.t("capture-mode-busy"));
            }
            let thermal = if ui.available_width() >= TWO_COLUMNS_FROM {
                // Readings and the trend on the left, the controls on the right.
                let mut request = None;
                ui.columns(2, |columns| {
                    temperature(&mut columns[0], status, language);
                    self.trend(&mut columns[0], language);
                    request = self.thermal(&mut columns[1], (caps, status), language, ready);
                });
                request
            } else {
                temperature(ui, status, language);
                self.trend(ui, language);
                self.thermal(ui, (caps, status), language, ready)
            };
            thermal.or_else(|| {
                mode.filter(|m| Some(*m) != status.readout_mode)
                    .map(Request::Readout)
            })
        })
        .flatten()
    }

    /// Cooling controls, or why there are none.
    pub(super) fn thermal(
        &mut self,
        ui: &mut egui::Ui,
        (caps, status): (&CameraCapabilitiesDto, &CameraStatusDto),
        language: Language,
        ready: bool,
    ) -> Option<Request> {
        let cooling = if caps.can_set_temperature {
            self.controls(ui, status, language, ready)
        } else {
            ui.label(language.t("devices-this-camera-has-no-adjustable-cooler"));
            None
        };
        if caps.has_dew_heater {
            let mut on = status.dew_heater_on.unwrap_or_default();
            if ui
                .add_enabled(
                    ready,
                    crate::theme::components::Check::new(&mut on, language.t("devices-dew-heater")),
                )
                .changed()
            {
                return Some(Request::Dew(on));
            }
        }
        cooling
    }

    fn controls(
        &mut self,
        ui: &mut egui::Ui,
        status: &CameraStatusDto,
        language: Language,
        enabled: bool,
    ) -> Option<Request> {
        let mut target_c = self
            .target_override
            .or(status.target_temperature_c)
            .filter(|target| TARGET_RANGE.contains(target))
            .unwrap_or(-10.0);
        if Field::new(language.t("devices-cooling-target"))
            .read_only(!enabled)
            .number(ui, &mut target_c, TARGET_RANGE, Some("°C"))
            .changed()
        {
            self.target_override = Some(target_c);
        }
        ui.horizontal_wrapped(|ui| {
            let cool = ui.add_enabled(
                enabled,
                Button::primary(language.t("devices-cool-to-target")),
            );
            let warm = ui.add_enabled(
                enabled && status.cooler_on != Some(false),
                Button::secondary(language.t("devices-warm-camera")),
            );
            if cool.clicked() {
                Some(Request::Cool(CoolingRequest {
                    target_c,
                    duration_s: None,
                }))
            } else if warm.clicked() {
                Some(Request::Warm(WarmingRequest::default()))
            } else {
                None
            }
        })
        .inner
    }

    fn trend(&self, ui: &mut egui::Ui, language: Language) {
        let Some((latest, _)) = self.samples.back().filter(|_| self.samples.len() > 1) else {
            return;
        };
        let points: Vec<_> = self
            .samples
            .iter()
            .map(|(time, temperature)| {
                [
                    -latest.duration_since(*time).as_secs_f64() / 60.0,
                    *temperature,
                ]
            })
            .collect();
        let t = theme::tokens(ui.ctx());
        let label = language.t("devices-sensor-temperature-trend");
        ui.label(label);
        Plot::new("rig-camera-temperature")
            .height(t.size.control_height * 3.0)
            .x_axis_label(language.t("devices-time-min"))
            .y_axis_label("°C")
            .allow_drag(false)
            .allow_scroll(false)
            .allow_zoom(false)
            .allow_boxed_zoom(false)
            .allow_axis_zoom_drag(false)
            .show(ui, |plot| {
                plot.line(Line::new(label, points).color(t.color.chart[0]));
            });
    }
}

fn temperature(ui: &mut egui::Ui, status: &CameraStatusDto, language: Language) {
    let value = status
        .temperature_c
        .map_or_else(|| "-".to_owned(), |value| language.decimal(value, 1));
    ui.add(Readout::new(language.t("devices-sensor-temperature"), &value).unit("°C"));
    if status.temperature_ramp.active {
        ui.label(status.temperature_ramp.target_c.map_or_else(
            || language.t("devices-temperature-ramp-running").to_owned(),
            |target| {
                tr!(
                    language,
                    "devices-temperature-ramp-to",
                    target = language.decimal(target, 1)
                )
            },
        ));
    } else if let Some(cooler_on) = status.cooler_on {
        ui.label(if !cooler_on {
            language.t("devices-cooler-off")
        } else if status.at_target_temperature == Some(true) {
            language.t("devices-at-target-temperature")
        } else {
            language.t("devices-cooler-on")
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::mount;
    use crate::test_window::BuildCtx;
    use crate::theme::Theme;
    use egui_kittest::{Harness, kittest::Queryable};
    use ferrosky_client::ClientConfig;
    use ferrosky_proto::{DeviceKindDto, PulseDirectionDto, TrackingModeDto};
    use ferrosky_testkit::daemon::{self, SpawnOptions};

    #[tokio::test]
    async fn simulator_rig_cools_warms_tracks_jogs_and_parks() {
        let run = tempfile::tempdir().unwrap();
        let daemon = daemon::spawn(
            daemon::binary().await.unwrap(),
            run.path(),
            "rig-card-controls",
            SpawnOptions {
                port: Some(0),
                deployment: Some(format!(
                    "[alpaca]\ndiscover=false\n[ascom]\nenabled=false\n[paths]\nclaim_runtime_dir={}\n",
                    serde_json::json!(run.path().join("claims")),
                )),
                ..SpawnOptions::default()
            },
        ).await.unwrap();
        let client = Client::new(
            ClientConfig::new(daemon.base_url().clone()).with_token(&daemon.admin_token),
        )
        .unwrap();
        let connected = Duration::from_secs(8);
        client
            .connect_and_wait(DeviceKindDto::Camera, Some("sim:camera"), connected)
            .await
            .unwrap();
        client
            .connect_and_wait(DeviceKindDto::Mount, Some("sim:mount"), connected)
            .await
            .unwrap();

        let camera_panel = exercise_thermal_controls(&client).await;
        exercise_mount_controls(&client).await;
        check_controls(
            camera_panel,
            client.camera_state().await.unwrap(),
            client.mount_state().await.unwrap(),
        );
        daemon.shutdown().await.unwrap();
    }

    fn check_controls(
        mut camera_panel: Panel,
        camera: CameraStateDto,
        mount: ferrosky_proto::MountStateDto,
    ) {
        let mut mount_panel = mount::Panel::default();
        let mut initialized = false;
        let mut harness = Harness::builder()
            .with_size([520.0, 640.0])
            .build_ctx_state(
                move |ctx, (show_mount, action)| {
                    if !initialized {
                        Theme::Night.apply(ctx);
                        initialized = true;
                        ctx.request_repaint();
                        return;
                    }
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        if *show_mount {
                            let context = mount::Context {
                                ready: true,
                                block: None,
                                refused: false,
                            };
                            if let Some(request) = mount_panel
                                .show(ui, Some(&mount), Language::English, &context)
                                .request
                            {
                                *action = Some(request);
                            }
                        } else {
                            let _ = camera_panel.show(ui, Some(&camera), Language::English, true);
                        }
                    });
                },
                (false, None),
            );
        harness.run();
        let check_target = |label: &str, rect: egui::Rect| {
            assert!(
                rect.width() >= 44.0 && rect.height() >= 44.0,
                "{label}: {rect:?}"
            );
            assert!(
                rect.right() <= 520.0 && rect.bottom() <= 640.0,
                "{label}: {rect:?}"
            );
        };
        let _ = harness.get_by_label("Sensor temperature trend");
        check_target(
            "Cool to target",
            harness.get_by_label("Cool to target").rect(),
        );

        harness.state_mut().0 = true;
        harness.run();
        for label in [
            "Park mount",
            "Move north while held",
            "Move south while held",
            "Move east while held",
            "Move west while held",
        ] {
            check_target(label, harness.get_by_label(label).rect());
        }
        harness.get_by_label("Park mount").click();
        harness.run();
        let _ = harness.get_by_label("Keep position");
        harness.key_press(egui::Key::Enter);
        harness.run();
        assert_eq!(harness.state().1, None);
        assert!(harness.query_by_label("Keep position").is_none());
    }

    async fn exercise_thermal_controls(client: &Client) -> Panel {
        let mut panel = Panel::default();
        let initial = client.camera_state().await.unwrap();
        panel.observe(&initial);
        let temperature = initial.status.unwrap().temperature_c.unwrap();
        let target_c = temperature - 2.0;
        Request::Cool(CoolingRequest {
            target_c,
            duration_s: Some(0.5),
        })
        .execute(client)
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let state = client.camera_state().await.unwrap();
                panel.observe(&state);
                let status = state.status.unwrap();
                if status.at_target_temperature == Some(true) {
                    assert!((status.temperature_c.unwrap() - target_c).abs() < 0.6);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        assert!(panel.samples.back().unwrap().1 < panel.samples.front().unwrap().1);

        Request::Warm(WarmingRequest {
            duration_s: Some(0.5),
        })
        .execute(client)
        .await
        .unwrap();
        assert_eq!(
            client
                .camera_state()
                .await
                .unwrap()
                .status
                .unwrap()
                .cooler_on,
            Some(false)
        );
        panel
    }

    async fn exercise_mount_controls(client: &Client) {
        mount::Request::Track(TrackingModeDto::Stopped)
            .execute(client)
            .await
            .unwrap();
        assert!(!client.mount_state().await.unwrap().status.unwrap().tracking);
        mount::Request::Track(TrackingModeDto::Sidereal)
            .execute(client)
            .await
            .unwrap();
        let before = client.mount_state().await.unwrap().status.unwrap();
        assert!(before.tracking);

        mount::Request::Jog(PulseDirectionDto::North)
            .execute(client)
            .await
            .unwrap();
        let after = client.mount_state().await.unwrap().status.unwrap();
        assert!((after.coordinates.dec_deg - before.coordinates.dec_deg).abs() > 1e-6);
        assert!(!after.pulse_guiding);

        mount::Request::Park.execute(client).await.unwrap();
        assert!(client.mount_state().await.unwrap().status.unwrap().at_park);
        mount::Request::Unpark.execute(client).await.unwrap();
        assert!(!client.mount_state().await.unwrap().status.unwrap().at_park);
    }
}
