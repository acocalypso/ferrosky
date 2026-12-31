// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Typed daemon requests issued off the UI thread.

use crate::analysis::{self, AutoStretch};
use ferrosky_client::{Client, ClientConfig, ClientError, RawPixels, StreamItem, TargetFavorite};
pub(super) use ferrosky_proto::catalog::CatalogObjectDto as Target;
pub(super) use ferrosky_proto::catalog::TargetFavoriteRequest;
use ferrosky_proto::catalog::{CatalogQuery, CatalogVisibility, PointVisibilityQuery};
use ferrosky_proto::{
    DevicesSummaryDto, GuiderStateDto, GuiderStateKind, Image, ImagingStateDto, Job, JobListQuery,
    JobState, Uuid,
};
use futures::StreamExt;
use reqwest::Url;
use std::time::Duration;

pub(super) struct Snapshot {
    pub(super) devices: DevicesSummaryDto,
    pub(super) imaging: ImagingStateDto,
    pub(super) jobs: Vec<Job>,
    pub(super) active_work: bool,
    pub(super) guider: GuiderStateDto,
    /// The group state; `None` when the daemon has no coordination route.
    pub(super) coordination: Option<ferrosky_proto::coord::CoordinationDto>,
}

impl Snapshot {
    /// The message that a sequence or a flat run uses the equipment, also between its pictures.
    /// Whoever starts something else then would take the equipment away from it.
    pub(super) fn occupied(&self) -> Option<&'static str> {
        occupied(&self.jobs)
    }
}

fn occupied(jobs: &[Job]) -> Option<&'static str> {
    let runs = |kind: &str| {
        jobs.iter()
            .any(|job| job.kind == kind && !job.state.is_terminal())
    };
    if runs("sequence.run") {
        Some("shell-why-sequence")
    } else {
        runs("flats.run").then_some("shell-why-flats")
    }
}

pub(super) struct ImageData {
    pub(super) image: Image,
    pub(super) pixels: RawPixels,
    pub(super) histogram: Vec<u32>,
    pub(super) auto: AutoStretch,
}

/// Whether `url` leads to this computer.
pub(super) fn is_local(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

pub(super) fn connect(address: &str, token: &str) -> Result<Client, String> {
    let url = Url::parse(address.trim()).map_err(|error| error.to_string())?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !matches!(url.path(), "/" | "")
    {
        return Err("Enter the daemon’s HTTP or HTTPS address with no path.".to_owned());
    }
    let loopback = is_local(&url);
    let mut config = ClientConfig::new(url);
    config.timeout = Duration::from_secs(6);
    if !token.trim().is_empty() {
        config = config.with_token(token.trim());
    }
    let mut transport = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    if loopback {
        transport = transport.no_proxy();
    }
    Client::with_http_builder(config, transport)
        .map_err(|error| crate::i18n::client_error_text(&error))
}

pub(super) async fn snapshot(client: &Client) -> Result<Snapshot, ClientError> {
    let query = JobListQuery {
        limit: Some(20),
        ..JobListQuery::default()
    };

    let queued = JobListQuery {
        limit: Some(1),
        state: Some(JobState::Queued),
        ..JobListQuery::default()
    };
    let running = JobListQuery {
        state: Some(JobState::Running),
        ..queued.clone()
    };
    let (devices, imaging, jobs, queued, running, guider, coordination) = tokio::try_join!(
        client.devices(),
        client.imaging_state(),
        client.jobs(&query),
        client.jobs(&queued),
        client.jobs(&running),
        client.guider_state(),
        async { Ok::<_, ClientError>(client.coordination().await.ok()) },
    )?;
    let active_work = imaging.busy
        || imaging.save_queue.length != 0
        || !queued.items.is_empty()
        || !running.items.is_empty()
        || !matches!(
            guider.state,
            GuiderStateKind::Disconnected | GuiderStateKind::Stopped | GuiderStateKind::Failed
        );

    Ok(Snapshot {
        devices,
        imaging,
        jobs: jobs.items,
        active_work,
        guider,
        coordination,
    })
}

pub(super) async fn image(client: &Client, id: Uuid) -> Result<ImageData, ClientError> {
    let (image, pixels) = tokio::try_join!(client.image(id), client.pixels(id))?;
    let (histogram, auto, pixels) = tokio::task::spawn_blocking(move || {
        let histogram = analysis::histogram(&pixels.data, pixels.bit_depth);
        let auto = analysis::auto_stretch(&pixels.data, pixels.bit_depth);
        (histogram, auto, pixels)
    })
    .await
    .map_err(|error| ClientError::Decode(error.to_string()))?;
    Ok(ImageData {
        image,
        pixels,
        histogram,
        auto,
    })
}

/// Decode a daemon JPEG without spending a Tokio worker on image processing.
pub(super) async fn decode_preview(
    bytes: impl AsRef<[u8]> + Send + 'static,
) -> Result<eframe::egui::ColorImage, ClientError> {
    tokio::task::spawn_blocking(move || {
        let pixels =
            ::image::load_from_memory_with_format(bytes.as_ref(), ::image::ImageFormat::Jpeg)
                .map_err(|error| ClientError::Decode(error.to_string()))?
                .into_rgba8();
        let size = [pixels.width() as usize, pixels.height() as usize];
        Ok(eframe::egui::ColorImage::from_rgba_unmultiplied(
            size, &pixels,
        ))
    })
    .await
    .map_err(|error| ClientError::Decode(error.to_string()))?
}

/// Objects by name that pass the filter.
pub(super) async fn search(
    client: &Client,
    text: &str,
    filter: crate::targets::Filter,
) -> Result<Vec<Target>, ClientError> {
    client
        .catalog_search(&CatalogQuery {
            q: Some(text.to_owned()),
            limit: Some(crate::targets::MATCHES),
            visible_tonight: filter.tonight.then_some(true),
            max_surface_brightness: filter.surface,
            ..CatalogQuery::default()
        })
        .await
}

pub(super) async fn visibility(
    client: &Client,
    id: &str,
) -> Result<CatalogVisibility, ClientError> {
    client.catalog_visibility(id, None).await
}

/// The same forecast for a position that is no catalogue object, under the id the page uses.
pub(super) async fn point_visibility(
    client: &Client,
    id: String,
    position: ferrosky_proto::Coordinates,
) -> Result<(String, CatalogVisibility), ClientError> {
    let query = PointVisibilityQuery {
        ra_deg: position.ra_deg,
        dec_deg: position.dec_deg,
        at: None,
    };
    let forecast = client.point_visibility(&query).await?;
    Ok((id, forecast))
}

pub(super) async fn favourites(client: &Client) -> Result<Vec<TargetFavorite>, ClientError> {
    client.targets().await
}

/// Store a favourite from explicit fields (manual coordinates, Undo) and return the new list.
pub(super) async fn create_favourite(
    client: &Client,
    request: TargetFavoriteRequest,
) -> Result<Vec<TargetFavorite>, ClientError> {
    client.create_target(&request).await?;
    client.targets().await
}

pub(super) async fn remove_favourite(
    client: &Client,
    id: Uuid,
) -> Result<Vec<TargetFavorite>, ClientError> {
    client.delete_target(id).await?;
    client.targets().await
}

/// The topic `watch` reports once per connection with the instance name of the daemon.
pub(super) const HELLO: &str = "ferrosky.hello";

/// The topic `watch` reports when the daemon refuses a command sent over the socket.
pub(super) const COMMAND_REFUSED: &str = "command.refused";

/// Follow the event stream and call `on_event` with the topic and payload of every device, job,
/// image, prompt or flat frame event, so the UI refreshes at once instead of waiting for the
/// next poll. Reconnects forever. `commands` always holds the sender of the stream that is
/// open now, and is emptied while there is none. A refused command is reported as
/// [`COMMAND_REFUSED`] and does not end the stream.
pub(super) async fn watch(
    client: Client,
    commands: crate::devices::CommandSlot,
    on_event: impl Fn(&str, &serde_json::Value) + Send + 'static,
) {
    loop {
        let topics = [
            "device.*",
            "job.*",
            "image.*",
            "profile.*",
            "settings.changed",
            "guider.state",
            "guider.coach",
            "guider.hint",
            "guider.incident",
            "sequence.state",
            "sequence.changed",
            "sequence.node",
            "autofocus.*",
            "prompt.*",
            "flats.frame",
            "coord.*",
            // Its state, and its own events for its panels.
            "plugin.*",
        ];
        if let Ok(mut stream) = client.events(&topics, None).await {
            set_commander(&commands, Some(stream.commander()));
            on_event(
                HELLO,
                &serde_json::json!({ "instance": stream.hello().instance.name }),
            );
            while let Some(item) = stream.next().await {
                match item {
                    Ok(StreamItem::Event(event)) => on_event(&event.topic, &event.data),
                    Ok(_) => {}
                    Err(ClientError::Problem(problem)) => {
                        on_event(
                            COMMAND_REFUSED,
                            &serde_json::json!({ "detail": crate::i18n::problem_text(&problem) }),
                        );
                    }
                    Err(_) => break,
                }
            }
            set_commander(&commands, None);
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

fn set_commander(
    slot: &crate::devices::CommandSlot,
    commander: Option<ferrosky_client::Commander>,
) {
    *slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = commander;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sequence_and_a_flat_run_occupy_the_equipment_until_they_end() {
        let job = |kind: &str, state: &str| -> Job {
            serde_json::from_value(serde_json::json!({
                "id": "00000000-0000-0000-0000-000000000001", "kind": kind, "state": state,
                "progress": {}, "resources": [], "createdAt": "2026-12-31T00:00:00Z",
            }))
            .unwrap()
        };
        assert_eq!(occupied(&[]), None);
        assert_eq!(occupied(&[job("camera.expose", "running")]), None);
        assert_eq!(occupied(&[job("sequence.run", "succeeded")]), None);
        assert_eq!(
            occupied(&[job("flats.run", "running"), job("sequence.run", "running")]),
            Some("shell-why-sequence")
        );
        assert_eq!(
            occupied(&[job("flats.run", "running")]),
            Some("shell-why-flats")
        );
    }
}
