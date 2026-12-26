// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A simulator session using the same typed client as Ferrosky applications.

use anyhow::{Context, Result, bail, ensure};
use ferrosky_client::{Client, ClientConfig, EventStream, StreamItem, job_result};
use ferrosky_proto::{
    CameraStateDto, CaptureCamera, CaptureRequest, CaptureResult, DeviceKindDto, DeviceStateEvent,
    EventFrame, EventsResponse, FrameTypeDto, ImageSummary, MountStateDto, PreviewQuery,
    SlewRequest,
};
use futures::StreamExt;
use std::{env, path::PathBuf, time::Duration};
use tokio::io::AsyncReadExt;

const TOPICS: &[&str] = &["device.*", "job.*", "image.*"];
const JOB_TIMEOUT: Duration = Duration::from_secs(30);
const EVENT_TIMEOUT: Duration = Duration::from_secs(15);

async fn next_event(events: &mut EventStream, cursor: &mut u64) -> Result<EventFrame> {
    loop {
        match events.next().await.context("event stream closed")?? {
            StreamItem::Event(frame) => {
                ensure!(frame.seq > *cursor, "non-increasing event sequence");
                *cursor = frame.seq;
                return Ok(frame);
            }
            StreamItem::Gap { from, to } => bail!("missed events {from}..={to}"),
            StreamItem::Reconnected {
                session_changed: true,
            } => bail!("daemon restarted during the example"),
            StreamItem::Reconnected {
                session_changed: false,
            } => {}
        }
    }
}

async fn connect_and_slew(client: &Client, mut cursor: u64) -> Result<u64> {
    let mut events = client.events(TOPICS, Some(cursor)).await?;
    let camera: CameraStateDto = client.device_state(DeviceKindDto::Camera).await?;
    client
        .connect_and_wait(DeviceKindDto::Camera, Some("sim:camera"), JOB_TIMEOUT)
        .await?;
    client
        .connect_and_wait(DeviceKindDto::Mount, Some("sim:mount"), JOB_TIMEOUT)
        .await?;
    let mount: MountStateDto = client.device_state(DeviceKindDto::Mount).await?;
    let status = mount.status.context("mount has no connected status")?;
    let mut target = status.coordinates_j2000.unwrap_or(status.coordinates);
    target.ra_deg = (target.ra_deg + 2.0) % 360.0;
    let slew = SlewRequest {
        target: Some(target),
        alt_az: None,
        // Let the daemon refuse a target below the horizon or while a sequence runs.
        guard: Some(true),
    };
    client
        .run_job("/devices/mount/slew", &slew, JOB_TIMEOUT)
        .await?;
    tokio::time::timeout(EVENT_TIMEOUT, async {
        let mut camera = camera.connected;
        let mut mount = false;
        while !(camera && mount) {
            let frame = next_event(&mut events, &mut cursor).await?;
            if frame.topic == "device.state" {
                println!("{}", serde_json::to_string(&frame)?);
                let state: DeviceStateEvent = serde_json::from_value(frame.data)?;
                camera |= state.connected && state.kind == DeviceKindDto::Camera;
                mount |= state.connected && state.kind == DeviceKindDto::Mount;
            }
        }
        Ok(cursor)
    })
    .await
    .context("waiting for camera and mount state events")?
}

async fn capture(client: &Client) -> Result<CaptureResult> {
    let request = CaptureRequest {
        camera: CaptureCamera::Camera,
        exposure_s: 1.0,
        type_: FrameTypeDto::Light,
        binning: None,
        gain: None,
        offset: None,
        readout_mode: None,
        subframe: None,
        filter: None,
        save: true,
        target_name: None,
        count: 1,
    };
    let mut job = client.capture(&request, Some(JOB_TIMEOUT)).await?;
    if !job.state.is_terminal() {
        job = client.wait_job(job.id, JOB_TIMEOUT).await?;
    }
    Ok(job_result(&job)?)
}

async fn confirm_save(
    client: &Client,
    mut cursor: u64,
    image_id: ferrosky_proto::Uuid,
) -> Result<()> {
    let mut events = client.events(TOPICS, Some(cursor)).await?;
    tokio::time::timeout(EVENT_TIMEOUT, async {
        let mut captured = false;
        loop {
            let frame = next_event(&mut events, &mut cursor).await?;
            if matches!(frame.topic.as_str(), "image.captured" | "image.saved") {
                let image: ImageSummary = serde_json::from_value(frame.data.clone())?;
                if image.id == image_id {
                    if frame.topic == "image.saved" {
                        ensure!(captured, "image.saved arrived before image.captured");
                        println!("{}", serde_json::to_string(&frame)?);
                        return Ok(());
                    }
                    captured = true;
                }
            }
        }
    })
    .await
    .context("waiting for image capture and save events")?
}

#[tokio::main]
async fn main() -> Result<()> {
    let base = env::var("FERROSKY_URL").unwrap_or_else(|_| "http://127.0.0.1:7420".to_owned());
    let mut config = ClientConfig::new(base.parse().context("invalid FERROSKY_URL")?);
    if let Ok(token) = env::var("FERROSKY_TOKEN")
        && !token.is_empty()
    {
        config = config.with_token(token);
    }
    let client = Client::new(config)?;
    let info = client.system_info().await?;
    ensure!(
        info.features.iter().any(|feature| feature == "sim"),
        "start ferroskyd with --sim before running this example"
    );
    println!(
        "Connected to {} on port {}",
        info.instance.name, info.instance.port
    );

    let initial: EventsResponse = client.get_json("/events?topics=").await?;
    let cursor = connect_and_slew(&client, initial.last_seq).await?;
    // Capture while disconnected, then resume to replay the image lifecycle.
    let image_id = capture(&client)
        .await?
        .image_id
        .context("capture returned no image")?;
    confirm_save(&client, cursor, image_id).await?;

    let output = env::args_os()
        .nth(1)
        .map_or_else(|| PathBuf::from("target/m1-rust"), PathBuf::from);
    tokio::fs::create_dir_all(&output).await?;
    let preview_path = output.join(format!("{image_id}.jpg"));
    let fits_path = output.join(format!("{image_id}.fits"));
    let query = PreviewQuery {
        format: Some("jpeg".to_owned()),
        width: Some(1280),
        ..PreviewQuery::default()
    };
    let preview = client.preview(image_id, &query).await?;
    ensure!(preview.starts_with(&[0xff, 0xd8]), "preview is not a JPEG");
    tokio::fs::write(&preview_path, preview).await?;
    client.download_file(image_id, &fits_path).await?;
    let mut signature = [0; 8];
    tokio::fs::File::open(&fits_path)
        .await?
        .read_exact(&mut signature)
        .await?;
    ensure!(&signature == b"SIMPLE  ", "download is not a FITS file");
    println!(
        "Wrote {}\nWrote {}",
        preview_path.display(),
        fits_path.display()
    );
    Ok(())
}
