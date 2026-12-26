// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Hardware test: connect the first gphoto2 camera and take pictures.
//!
//! ```text
//! capture                     list the cameras
//! capture <iso> <s>...        take one picture per duration, for example: capture 800 0.01 2 45
//! capture --abort <s>         start a bulb exposure of 120 s and abort it after <s> seconds
//! ```

use std::error::Error;
use std::time::{Duration, Instant};

use ferrosky_core::CancellationToken;
use ferrosky_core::kind::DeviceKind;
use ferrosky_dev_gphoto::GphotoProvider;
use ferrosky_equipment::{
    ActorCtx, AnyHandle, CameraConfig, CameraHandle, DeviceProvider, DisconnectReason,
    ExposureRequest,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter("warn,ferrosky_dev_gphoto=debug")
        .init();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let raw_library = std::env::var_os("FERROSKY_LIBRAW").map(Into::into);
    let provider = GphotoProvider::new(raw_library);
    let found = provider.discover(DeviceKind::Camera).await?;
    if found.is_empty() {
        println!("no camera (or libgphoto2 is not installed)");
    }
    for camera in &found {
        println!("{}  libgphoto2 {}", camera.id, camera.driver_version);
    }
    let (Some(descriptor), Some(first)) = (found.into_iter().next(), arguments.first()) else {
        return Ok(());
    };
    let context = ActorCtx::new(DeviceKind::Camera, descriptor);
    let AnyHandle::Camera(camera) = provider.open(context).await? else {
        return Err("not a camera".into());
    };
    let start = Instant::now();
    camera.connect(&CancellationToken::new()).await?;
    println!("connected in {:?}", start.elapsed());
    let result = if first == "--abort" {
        abort(&camera, arguments.get(1).map_or(Ok(5.0), |s| s.parse())?).await
    } else {
        pictures(&camera, first.parse()?, &arguments[1..]).await
    };
    camera.disconnect(DisconnectReason::User).await?;
    println!("disconnected");
    result
}

async fn pictures(
    camera: &CameraHandle,
    iso: i32,
    durations: &[String],
) -> Result<(), Box<dyn Error>> {
    println!("{:#?}", camera.state().capabilities);
    let config = CameraConfig {
        gain: Some(iso),
        ..CameraConfig::default()
    };
    camera.configure(config).await?;
    println!("{:?}", camera.state().status);
    for duration in durations {
        let request = ExposureRequest::light(Duration::try_from_secs_f64(duration.parse()?)?);
        let start = Instant::now();
        let frame = camera.expose(request, &CancellationToken::new()).await?;
        let pixels: &[u16] = &frame.pixels;
        let sum: u64 = pixels.iter().map(|&pixel| u64::from(pixel)).sum();
        println!(
            "{duration} s: {}x{} {} bit {:?}, nominal {:?}, min {:?} max {:?} mean {:.1}, took {:?}",
            frame.width,
            frame.height,
            frame.bit_depth,
            frame.sensor_type,
            frame.exposure_duration,
            pixels.iter().min(),
            pixels.iter().max(),
            sum as f64 / pixels.len().max(1) as f64,
            start.elapsed(),
        );
    }
    for property in camera.properties().await? {
        if property.name != "serialNumber" {
            println!("{} = {}", property.name, property.value);
        }
    }
    Ok(())
}

async fn abort(camera: &CameraHandle, after_s: f64) -> Result<(), Box<dyn Error>> {
    let running = {
        let camera = camera.clone();
        tokio::spawn(async move {
            let request = ExposureRequest::light(Duration::from_mins(2));
            camera.expose(request, &CancellationToken::new()).await
        })
    };
    tokio::time::sleep(Duration::try_from_secs_f64(after_s)?).await;
    let start = Instant::now();
    camera.abort().await?;
    println!("abort answered after {:?}", start.elapsed());
    println!("exposure ended with: {:?}", running.await?.err());
    Ok(())
}
