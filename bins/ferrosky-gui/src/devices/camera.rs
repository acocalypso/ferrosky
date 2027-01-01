// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! What a camera is, what it is set to, its cooling controls and recent sensor temperature.

use super::{device_card, finish_within};
use crate::i18n::tr;
use crate::theme::{
    self,
    components::{Button, Field, FieldWidth, Readout},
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

/// A control operation for a camera.
pub(crate) enum Request {
    /// How much of the USB bandwidth the camera uses.
    Usb(i32),
    /// Toggle the window heater independently of sensor cooling.
    Dew(bool),
    /// Turn on the cooler and ramp to the chosen temperature.
    Cool(CoolingRequest),
    /// Ramp toward ambient and switch the cooler off.
    Warm(WarmingRequest),
    /// Switch the cooler off at once. A running ramp ends.
    CoolerOff,
}

impl Request {
    /// Whether this runs for minutes beside everything else the camera does.
    pub(crate) const fn is_ramp(&self) -> bool {
        matches!(self, Self::Cool(_) | Self::Warm(_))
    }

    /// Dispatch the operation and wait for its daemon job to complete.
    pub(crate) async fn execute(self, client: &Client, guide: bool) -> Result<(), String> {
        let job = match self {
            Self::Usb(_) | Self::Dew(_) | Self::CoolerOff => {
                let mut patch = ferrosky_proto::CameraConfigPatch::default();
                if let Self::Usb(limit) = self {
                    patch.usb_limit = Some(limit);
                } else if let Self::Dew(on) = self {
                    patch.dew_heater_on = Some(on);
                } else {
                    patch.cooler_on = Some(false);
                }
                return if guide {
                    client.guide_camera_config(&patch).await
                } else {
                    client.camera_config(&patch).await
                }
                .map(|_| ())
                .map_err(|error| crate::i18n::client_error_text(&error));
            }
            Self::Cool(request) if guide => client.guide_camera_cooling(&request).await,
            Self::Cool(request) => client.camera_cooling(&request).await,
            Self::Warm(request) if guide => client.guide_camera_warming(&request).await,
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
    usb_override: Option<f64>,
    samples: VecDeque<(Instant, f64)>,
}

impl Panel {
    /// Append the reading from a new daemon snapshot. Repainting never creates samples.
    pub(crate) fn observe(&mut self, state: &CameraStateDto) {
        let device_id = state.device.as_ref().map(|device| device.id.as_str());
        if !state.connected || device_id != self.device_id.as_deref() {
            self.samples.clear();
            self.target_override = None;
            self.usb_override = None;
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
            let ready = enabled && status.state == CameraStateKind::Idle;
            // What changes during the night comes first, then what the camera is.
            let has_temperature = status.temperature_c.is_some() || caps.can_set_temperature;
            let mut request = None;
            if has_temperature || caps.has_dew_heater {
                if has_temperature {
                    temperature(ui, caps, status, language);
                }
                if caps.can_set_temperature {
                    self.trend(ui, language);
                }
                request = self.thermal(ui, (caps, status), language, ready);
                ui.add_space(theme::space(ui).stack);
            }
            facts(ui, caps, status, language);
            let usb = self.usb_limit(ui, caps, status, language, ready);
            let has_controls =
                caps.can_set_temperature || caps.has_dew_heater || caps.usb_limit.can_set;
            if !ready && has_controls {
                ui.weak(language.t("capture-mode-busy"));
            }
            request.or(usb)
        })
        .flatten()
    }

    /// The USB limit, sent when the user is done with the field.
    fn usb_limit(
        &mut self,
        ui: &mut egui::Ui,
        caps: &CameraCapabilitiesDto,
        status: &CameraStatusDto,
        language: Language,
        ready: bool,
    ) -> Option<Request> {
        let range = &caps.usb_limit;
        if !range.can_set || range.min >= range.max {
            return None;
        }
        let current = f64::from(status.usb_limit.unwrap_or(range.default));
        let mut limit = self.usb_override.unwrap_or(current);
        let response = Field::new(language.t("devices-usb-limit"))
            .read_only(!ready)
            .number(
                ui,
                &mut limit,
                f64::from(range.min)..=f64::from(range.max),
                None,
            );
        if response.changed() {
            self.usb_override = Some(limit);
        }
        if !(response.lost_focus() || response.drag_stopped()) {
            return None;
        }
        let limit = self.usb_override.take()?.round();
        #[allow(
            clippy::cast_possible_truncation,
            reason = "inside the range of an i32"
        )]
        ((limit - current).abs() > 0.5).then_some(Request::Usb(limit as i32))
    }

    /// Cooling controls and the dew heater, as far as the camera has them.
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
        // Beside other controls the buttons join their row, so the row breaks only where it must.
        let in_a_row = ui.layout().is_horizontal();
        if Field::new(language.t("devices-cooling-target"))
            .width(if in_a_row {
                FieldWidth::Narrow
            } else {
                FieldWidth::Default
            })
            .read_only(!enabled)
            .number(ui, &mut target_c, TARGET_RANGE, Some("°C"))
            .changed()
        {
            self.target_override = Some(target_c);
        }
        let buttons = |ui: &mut egui::Ui| {
            let cool = ui.add_enabled(
                enabled,
                Button::primary(language.t("devices-cool-to-target")),
            );
            // A driver can report the cooler wrongly, so the card always offers to end cooling.
            // The row of the capture page has no room for buttons that should have no effect.
            let cooling = status.cooler_on != Some(false) || status.temperature_ramp.active;
            let mut button = |text| {
                (cooling || !in_a_row)
                    .then(|| ui.add_enabled(enabled, Button::secondary(language.t(text))))
                    .is_some_and(|button| button.clicked())
            };
            let warm = button("devices-warm-camera");
            let off = button("devices-switch-cooler-off");
            if cool.clicked() {
                Some(Request::Cool(CoolingRequest {
                    target_c,
                    duration_s: None,
                }))
            } else if warm {
                Some(Request::Warm(WarmingRequest::default()))
            } else if off {
                Some(Request::CoolerOff)
            } else {
                None
            }
        };
        if in_a_row {
            buttons(ui)
        } else {
            ui.horizontal_wrapped(buttons).inner
        }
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
            .x_axis_formatter(move |mark, _| language.axis(mark))
            .y_axis_formatter(move |mark, _| language.axis(mark))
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

/// The data sheet of the sensor and what the camera is set to now.
fn facts(
    ui: &mut egui::Ui,
    caps: &CameraCapabilitiesDto,
    status: &CameraStatusDto,
    language: Language,
) {
    let mut rows = Vec::new();
    if let Some(sensor) = caps.sensor_name.as_ref().filter(|name| !name.is_empty()) {
        rows.push(("devices-camera-sensor", sensor.clone()));
    }
    rows.push((
        "devices-camera-resolution",
        format!("{} x {} px", caps.width_px, caps.height_px),
    ));
    if let Some(size) = caps.pixel_size_um.filter(|size| *size > 0.0) {
        rows.push((
            "devices-camera-pixel-size",
            format!("{} µm", language.decimal(size, 2)),
        ));
    }
    rows.push((
        "devices-camera-colour",
        match caps.sensor_type.as_str() {
            "mono" => language.t("devices-camera-mono").to_owned(),
            "color" | "colour" => language.t("devices-camera-one-shot").to_owned(),
            pattern => format!(
                "{} ({})",
                language.t("devices-camera-one-shot"),
                pattern.to_uppercase()
            ),
        },
    ));
    if caps.bit_depth > 0 {
        rows.push(("devices-camera-depth", format!("{} bit", caps.bit_depth)));
    }
    if caps.exposure_max_s > 0.0 {
        rows.push((
            "devices-camera-exposure",
            tr!(
                language,
                "devices-camera-exposure-range",
                min = seconds(caps.exposure_min_s, language),
                max = seconds(caps.exposure_max_s, language)
            ),
        ));
    }
    let mut now = Vec::new();
    if let Some(gain) = status.gain.filter(|_| caps.gain.can_set) {
        now.push(format!("{} {gain}", language.t("profile-camera-gain")));
    }
    if let Some(offset) = status.offset.filter(|_| caps.offset.can_set) {
        now.push(format!("{} {offset}", language.t("profile-camera-offset")));
    }
    now.push(format!("{0}x{0}", status.binning));
    if let Some(mode) = status
        .readout_mode
        .filter(|_| caps.readout_modes.len() > 1)
        .and_then(|mode| caps.readout_modes.get(usize::try_from(mode).ok()?))
    {
        now.push(crate::capture::readout_name(mode, language).to_owned());
    }
    rows.push(("devices-camera-now", now.join(", ")));
    let ink = theme::tokens(ui.ctx()).color.ink_muted;
    egui::Grid::new("camera-facts")
        .num_columns(2)
        .min_row_height(0.0)
        .spacing([theme::space(ui).stack, theme::space(ui).inline])
        .show(ui, |ui| {
            for (name, value) in rows {
                ui.label(egui::RichText::new(language.t(name)).color(ink));
                ui.add(egui::Label::new(value).wrap());
                ui.end_row();
            }
        });
}

/// A length of time as people write it: 32 µs, 1.5 ms, 30 s, 60 min.
fn seconds(value: f64, language: Language) -> String {
    let (value, unit) = if value >= 120.0 {
        (value / 60.0, "min")
    } else if value >= 1.0 || value <= 0.0 {
        (value, "s")
    } else if value >= 1e-3 {
        (value * 1e3, "ms")
    } else {
        (value * 1e6, "µs")
    };
    let digits = usize::from((value - value.round()).abs() > 0.05);
    format!("{} {unit}", language.decimal(value, digits))
}

fn temperature(
    ui: &mut egui::Ui,
    caps: &CameraCapabilitiesDto,
    status: &CameraStatusDto,
    language: Language,
) {
    if let Some(value) = status.temperature_c {
        let value = language.decimal(value, 1);
        ui.add(Readout::new(language.t("devices-sensor-temperature"), &value).unit("°C"));
    }
    if !caps.can_set_temperature {
        return;
    }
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
        check_ramp_can_be_ended(client.camera_state().await.unwrap());
        check_controls(
            camera_panel,
            client.camera_state().await.unwrap(),
            client.mount_state().await.unwrap(),
        );
        daemon.shutdown().await.unwrap();
    }

    /// A running ramp must not lock the buttons that end it.
    fn check_ramp_can_be_ended(mut camera: CameraStateDto) {
        let status = camera.status.as_mut().unwrap();
        status.temperature_ramp.active = true;
        status.cooler_on = Some(true);
        let mut panel = Panel::default();
        let mut harness = Harness::builder()
            .with_size([520.0, 640.0])
            .build_ctx_state(
                move |ctx, request: &mut Option<Request>| {
                    Theme::Night.apply(ctx);
                    egui::CentralPanel::default().show(&mut crate::test_window::root(ctx), |ui| {
                        if let Some(new) = panel.show(ui, Some(&camera), Language::English, true) {
                            *request = Some(new);
                        }
                    });
                },
                None,
            );
        harness.run_steps(3);
        harness.get_by_label("Warm camera").click();
        harness.run_steps(2);
        assert!(matches!(harness.state(), Some(Request::Warm(_))));
        harness.get_by_label("Switch cooler off").click();
        harness.run_steps(2);
        assert!(matches!(harness.state(), Some(Request::CoolerOff)));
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
                                tilt: None,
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
        .execute(client, false)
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
        .execute(client, false)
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
