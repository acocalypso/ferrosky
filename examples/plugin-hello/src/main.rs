// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! An example plugin: a step for sequences, a settings section, a panel and a frame stream.

use ferrosky_plugin::proto::{CaptureResult, ImageSummary};
use ferrosky_plugin::{Failure, FrameRequest, Host, Instruction, Plugin, Request, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fmt::Display;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// Must be the version in `plugin.toml`.
const VERSION: &str = "0.1.0";
/// How long the button measures.
const MEASURE: Duration = Duration::from_secs(10);

/// What to measure: the body of `POST /speed`, which may be empty.
#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
struct Speed {
    exposure_s: f64,
    /// A part of the sensor: x, y, width, height.
    region: Option<(u32, u32, u32, u32)>,
}

impl Default for Speed {
    fn default() -> Self {
        Self {
            exposure_s: 0.005,
            region: None,
        }
    }
}

/// What the parts of the plugin share.
#[derive(Default)]
struct Shared {
    stars: AtomicU32,
    measuring: AtomicBool,
}

fn plugin() -> Plugin {
    let shared = Arc::new(Shared::default());
    let (for_step, for_state, for_speed) = (shared.clone(), shared.clone(), shared);
    Plugin::new(VERSION)
        .settings()
        .instruction("wait-for-stars", move |call| {
            wait_for_stars(call, for_step.clone())
        })
        .route("/state", move |_| {
            let state = json!({
                "stars": for_state.stars.load(Ordering::Relaxed),
                "measuring": for_state.measuring.load(Ordering::Relaxed),
            });
            async move { Response::json(&state) }
        })
        .route("/speed", move |request| {
            let answer = speed(request, for_speed.clone());
            async move { answer }
        })
        .panel("main")
}

#[tokio::main]
async fn main() -> Result<(), ferrosky_plugin::Error> {
    plugin().run().await
}

/// The settings of the step, as in the manifest.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaitForStars {
    stars: u32,
    timeout_min: f64,
}

async fn wait_for_stars(call: Instruction, shared: Arc<Shared>) -> Result<Value, Failure> {
    let wanted: WaitForStars = call.settings_as()?;
    let end = Instant::now() + Duration::from_secs_f64(wanted.timeout_min * 60.0);
    let api = call.host.api();
    // Stop the running exposure too when the user skips the step.
    let stop = call.cancelled();
    loop {
        // Read every time: the user may change it while the step runs.
        let exposure = call.host.settings()["exposureS"].as_f64().unwrap_or(2.0);
        let job = api
            .post(
                "/imaging/captures",
                &json!({ "exposureS": exposure, "save": false }),
            )
            .await?;
        let job = tokio::select! {
            job = api.finish(&job) => job?,
            () = stop.cancelled() => {
                api.cancel(&job).await?;
                return Ok(Value::Null);
            }
        };
        let result: CaptureResult = serde_json::from_value(job.result.unwrap_or_default())?;
        let id = result.image_id.ok_or_else(|| Failure::new("no image"))?;
        let stars = count_stars(&call.host, id).await?;
        shared.stars.store(stars, Ordering::Relaxed);
        if stars >= wanted.stars {
            return Ok(json!({ "stars": stars }));
        }
        if Instant::now() >= end {
            return Err(Failure::new(format!(
                "only {stars} of {} stars were visible in time",
                wanted.stars
            )));
        }
        let fraction = f64::from(stars) / f64::from(wanted.stars);
        call.progress(Some(fraction), format!("{stars} of {} stars", wanted.stars));
    }
}

/// Ferrosky looks for stars after the capture has ended. `stats` arrives together with the count.
async fn count_stars(host: &Host, id: impl Display) -> Result<u32, Failure> {
    for _ in 0..300 {
        let image: ImageSummary = host.api().get(&format!("/images/{id}")).await?;
        if image.stats.is_some() {
            return Ok(image.star_count.unwrap_or(0));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(Failure::new("the image was not analysed"))
}

/// The button of the panel.
fn speed(request: Request, shared: Arc<Shared>) -> Response {
    let wanted = if request.body.is_empty() {
        Speed::default()
    } else {
        match request.json() {
            Ok(wanted) => wanted,
            Err(error) => return Response::problem(422, &error.to_string()),
        }
    };
    let Ok(exposure) = Duration::try_from_secs_f64(wanted.exposure_s) else {
        return Response::problem(422, "The exposure time is impossible.");
    };
    let mut frames = FrameRequest::new(exposure);
    frames.region = wanted.region;
    if shared.measuring.swap(true, Ordering::Relaxed) {
        return Response::problem(409, "The measurement is already running.");
    }
    // The measurement goes on after the answer. Its result arrives as events.
    tokio::spawn(async move {
        if let Err(error) = measure(&request.host, frames).await {
            request.host.health(false, Some(&error.to_string()));
        } else {
            request.host.health(true, None);
        }
        shared.measuring.store(false, Ordering::Relaxed);
    });
    Response::empty()
}

async fn measure(host: &Host, request: FrameRequest) -> Result<(), Failure> {
    let mut stream = host.open_frames(request).await?;
    let end = tokio::time::sleep(MEASURE);
    tokio::pin!(end);
    let mut second = tokio::time::interval(Duration::from_secs(1));
    second.tick().await;
    let mut since = Instant::now();
    let mut frames = 0_u32;
    loop {
        tokio::select! {
            () = &mut end => return Ok(()),
            _ = second.tick() => {
                let fps = f64::from(frames) / since.elapsed().as_secs_f64();
                host.event("speed", &json!({ "fps": fps, "dropped": stream.dropped() }));
                (since, frames) = (Instant::now(), 0);
            }
            frame = stream.next() => match frame {
                // `frame.pixels` has the data.
                Some(_) => frames += 1,
                None => return stream.error().map_or(Ok(()), |error| Err(Failure::new(error))),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrosky_plugin_meta::PluginManifest;

    #[test]
    fn the_manifest_is_valid() {
        let manifest = PluginManifest::parse(include_str!("../plugin.toml")).unwrap();
        manifest.validate().unwrap();
        assert_eq!(manifest.version, VERSION);
        let offers = format!("{:?}", plugin());
        for name in ["wait-for-stars", "/state", "/speed", "main"] {
            assert!(offers.contains(name), "{name}");
        }
    }
}
