// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Moving from N.I.N.A.: preview what a file would change, then apply it. Nothing that exists
//! is replaced unless the request allows it, and a profile file always gives a new profile.

use std::path::{Path, PathBuf};

use axum::extract::State;
use ferrosky_app::{CoreHandle, ProfileEvent, flats::ImportedFlat};
use ferrosky_nina_import::files::{
    self, FileError, ImportLine, ImportOutcome, ImportPreview, ImportRequest, LineStatus, Parsed,
    Payload, ProfileImport, TargetImport,
};
use ferrosky_nina_import::{ImportResult, ReportEntry};
use ferrosky_profile::{HorizonPoint, TargetFavorite};
use ferrosky_proto::{Problem, ProblemCode, Scope};
use utoipa::OpenApi;
use uuid::Uuid;

use crate::extract::Json;
use crate::map::profile;
use crate::problem::{ApiProblem, ApiResult};
use crate::route;
use crate::server::RouteTable;

/// N.I.N.A. import routes.
#[derive(OpenApi)]
#[openapi(
    paths(preview, apply),
    components(schemas(ImportRequest, ImportPreview, ImportOutcome))
)]
pub struct Doc;

/// Register the N.I.N.A. import routes.
#[must_use]
pub fn routes() -> RouteTable<CoreHandle> {
    let table = route!(RouteTable::new(), POST "/import/nina/preview" => preview, Scope::Control);
    route!(table, POST "/import/nina/apply" => apply, Scope::Control)
}

/// Read a N.I.N.A. profile, horizon file or target list and say what would be taken.
#[utoipa::path(post, path = "/import/nina/preview", operation_id = "previewNinaImport", tag = "import",
    security(("bearer" = ["control"])),
    request_body = ImportRequest,
    responses(
        (status = 200, description = "What the file would change", body = ImportPreview),
        (status = 422, description = "Too large, damaged or unknown file", body = Problem, content_type = "application/problem+json")
    ))]
async fn preview(
    State(core): State<CoreHandle>,
    Json(request): Json<ImportRequest>,
) -> ApiResult<Json<ImportPreview>> {
    let parsed = read(&request).await?;
    Ok(Json(plan(&core, &request, &parsed).await?))
}

/// Apply a file that was previewed: create the profile, set the horizon or save the targets.
#[utoipa::path(post, path = "/import/nina/apply", operation_id = "applyNinaImport", tag = "import",
    security(("bearer" = ["control"])),
    request_body = ImportRequest,
    responses(
        (status = 200, description = "What changed", body = ImportOutcome),
        (status = 422, description = "Too large, damaged or unknown file", body = Problem, content_type = "application/problem+json")
    ))]
async fn apply(
    State(core): State<CoreHandle>,
    Json(request): Json<ImportRequest>,
) -> ApiResult<Json<ImportOutcome>> {
    let parsed = read(&request).await?;
    let preview = plan(&core, &request, &parsed).await?;
    let mut outcome = ImportOutcome {
        kind: preview.kind,
        profile_id: None,
        profile_name: None,
        added: 0,
        replaced: 0,
        kept: 0,
    };
    match parsed.payload {
        Payload::Profile(import) => {
            create_profile(&core, *import, preview, &mut outcome).await?;
        }
        Payload::Horizon(horizon) => set_horizon(&core, horizon, request.overwrite, &mut outcome)?,
        Payload::Targets(import) => save_targets(&core, &import, request.overwrite, &mut outcome)?,
    }
    Ok(Json(outcome))
}

fn file_problem(error: &FileError) -> ApiProblem {
    ApiProblem::new(ProblemCode::ValidationFailed, error.to_string())
        .with_reason(error.reason(), &[])
}

fn internal(error: impl std::fmt::Display) -> ApiProblem {
    tracing::error!(%error, "N.I.N.A. import failed");
    ApiProblem::new(ProblemCode::Internal, "internal error")
}

async fn read(request: &ImportRequest) -> ApiResult<Parsed> {
    let (name, content) = (request.file_name.clone(), request.content.clone());
    tokio::task::spawn_blocking(move || files::parse(&name, &content))
        .await
        .map_err(internal)?
        .map_err(|error| file_problem(&error))
}

/// A free profile name: the wanted one, or with a number.
fn profile_name(core: &CoreHandle, request: &ImportRequest, import: &ProfileImport) -> String {
    let wanted = request
        .profile_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .unwrap_or(&import.name);
    let taken: Vec<String> = core
        .profiles()
        .list()
        .into_iter()
        .map(|profile| profile.name.to_lowercase())
        .collect();
    // One more number than there are profiles is always free.
    let last = u32::try_from(taken.len()).unwrap_or(u32::MAX - 2) + 2;
    std::iter::once(wanted.to_owned())
        .chain((2..=last).map(|n| format!("{wanted} ({n})")))
        .find(|name| !taken.contains(&name.to_lowercase()))
        .unwrap_or_else(|| wanted.to_owned())
}

/// The image folder of the profile, if it exists on the daemon's computer. Network paths are
/// not looked at: merely asking for one sends a login to that server.
async fn image_folder(folder: &str) -> Option<PathBuf> {
    if is_network_path(folder) || !Path::new(folder).is_absolute() {
        return None;
    }
    let path = PathBuf::from(folder);
    tokio::fs::metadata(&path)
        .await
        .is_ok_and(|meta| meta.is_dir())
        .then_some(path)
}

/// Windows takes `/` and `\` alike, so `\/server` is a network path as well.
fn is_network_path(folder: &str) -> bool {
    let mut start = folder.chars().take(2);
    let slash = |c: Option<char>| matches!(c, Some('/' | '\\'));
    slash(start.next()) && slash(start.next())
}

/// How a target of the file stands against the saved ones.
#[derive(Clone, Copy)]
enum Match {
    New,
    /// The saved target of the same name.
    Saved(Uuid),
    /// The file has the name twice; the second one is left out.
    Twice,
}

fn matches(existing: &[TargetFavorite], import: &TargetImport) -> Vec<Match> {
    let mut seen: Vec<String> = Vec::new();
    import
        .targets
        .iter()
        .map(|target| {
            let name = target.name.to_lowercase();
            if seen.contains(&name) {
                return Match::Twice;
            }
            let found = existing
                .iter()
                .find(|item| item.name.to_lowercase() == name)
                .map_or(Match::New, |item| Match::Saved(item.id));
            seen.push(name);
            found
        })
        .collect()
}

async fn plan(
    core: &CoreHandle,
    request: &ImportRequest,
    parsed: &Parsed,
) -> ApiResult<ImportPreview> {
    let mut lines = parsed.lines.clone();
    let mut name = None;
    let mut sequence = None;
    let active = core.profiles().active();
    match &parsed.payload {
        Payload::Profile(import) => {
            let free = profile_name(core, request, import);
            if let Some(line) = lines.iter_mut().find(|line| line.field == "profileName") {
                line.value.clone_from(&free);
            }
            name = Some(free);
            if let Some(folder) = &import.image_folder {
                let shown = folder.chars().take(200).collect::<String>();
                lines.push(if image_folder(folder).await.is_some() {
                    ImportLine::take("imageFolder", shown)
                } else {
                    ImportLine::skip("imageFolder", shown, "notOnDaemon")
                });
            }
        }
        Payload::Horizon(horizon) => {
            let current = &active.settings.site.horizon;
            if !current.is_empty() && current != horizon {
                for line in lines.iter_mut().filter(|l| l.field == "horizonPoints") {
                    line.status = LineStatus::Replace;
                    line.reason = Some("horizonExists".into());
                }
            }
        }
        Payload::Targets(import) => {
            let found = matches(&active.settings.target_favorites, import);
            let mut found = found.into_iter();
            for line in lines
                .iter_mut()
                .filter(|l| l.field == "target" && l.status == LineStatus::Take)
            {
                match found.next() {
                    Some(Match::Saved(_)) => {
                        line.status = if request.overwrite {
                            LineStatus::Replace
                        } else {
                            LineStatus::Keep
                        };
                        line.reason = Some("exists".into());
                    }
                    Some(Match::Twice) => {
                        line.status = LineStatus::Skip;
                        line.reason = Some("twice".into());
                    }
                    Some(Match::New) | None => {}
                }
            }
            if let Some(document) = &import.sequence {
                sequence = Some(ImportResult {
                    document: document.clone(),
                    report: Vec::<ReportEntry>::new(),
                });
            }
        }
    }
    Ok(ImportPreview {
        kind: parsed.kind,
        lines,
        profile_name: name,
        sequence,
    })
}

async fn create_profile(
    core: &CoreHandle,
    import: ProfileImport,
    preview: ImportPreview,
    outcome: &mut ImportOutcome,
) -> ApiResult<()> {
    let name = preview.profile_name.unwrap_or_else(|| import.name.clone());
    let mut settings = import.settings;
    if let Some(folder) = &import.image_folder {
        settings.imaging.directory = image_folder(folder).await;
    }
    let violations = settings.validate();
    if !violations.is_empty() {
        return Err(profile::problem(
            &ferrosky_profile::ProfileError::Validation(violations),
        ));
    }
    let created = core
        .profiles()
        .create(&name, None)
        .map_err(|error| profile::problem(&error))?;
    core.profiles()
        .update_settings(created.id, |current| *current = settings)
        .map_err(|error| profile::problem(&error))?;
    core.emit_profile(ProfileEvent::Created(created.id));
    let flats: Vec<ImportedFlat> = import
        .flats
        .into_iter()
        .map(|flat| ImportedFlat {
            filter: flat.filter.map(|id| id.to_string()),
            binning: flat.binning,
            gain: flat.gain,
            offset: flat.offset,
            brightness: flat.brightness,
            exposure_s: flat.exposure_s,
        })
        .collect();
    outcome.added = u32::try_from(flats.len()).unwrap_or(u32::MAX);
    core.import_flat_trained_exposures(created.id, flats)
        .await
        .map_err(internal)?;
    outcome.profile_id = Some(created.id);
    outcome.profile_name = Some(name);
    Ok(())
}

fn set_horizon(
    core: &CoreHandle,
    horizon: Vec<HorizonPoint>,
    overwrite: bool,
    outcome: &mut ImportOutcome,
) -> ApiResult<()> {
    let id = core.profiles().active().id;
    let points = u32::try_from(horizon.len()).unwrap_or(u32::MAX);
    let (mut added, mut replaced, mut kept) = (0, 0, 0);
    core.profiles()
        .update_settings(id, |settings| {
            let current = &mut settings.site.horizon;
            if *current == horizon || (!current.is_empty() && !overwrite) {
                kept = 1;
            } else {
                if current.is_empty() {
                    added = points;
                } else {
                    replaced = 1;
                }
                *current = horizon;
            }
        })
        .map_err(|error| profile::problem(&error))?;
    (outcome.added, outcome.replaced, outcome.kept) = (added, replaced, kept);
    if added + replaced > 0 {
        core.emit_profile(ProfileEvent::SettingsChanged {
            id,
            pointers: vec!["/site/horizon".into()],
        });
    }
    Ok(())
}

fn save_targets(
    core: &CoreHandle,
    import: &TargetImport,
    overwrite: bool,
    outcome: &mut ImportOutcome,
) -> ApiResult<()> {
    let id = core.profiles().active().id;
    let (mut added, mut replaced, mut kept) = (0, 0, 0);
    core.profiles()
        .update_settings(id, |settings| {
            let found = matches(&settings.target_favorites, import);
            for (target, found) in import.targets.iter().zip(found) {
                if matches!(found, Match::Twice) {
                    continue;
                }
                if let Match::Saved(existing) = found {
                    if !overwrite {
                        kept += 1;
                        continue;
                    }
                    // Notes and the catalogue link stay; the file has neither.
                    if let Some(item) = settings
                        .target_favorites
                        .iter_mut()
                        .find(|item| item.id == existing)
                    {
                        item.ra_deg = target.ra_deg;
                        item.dec_deg = target.dec_deg;
                        item.rotation_deg = target.rotation_deg;
                        replaced += 1;
                    }
                } else {
                    settings.target_favorites.push(TargetFavorite {
                        id: Uuid::now_v7(),
                        name: target.name.clone(),
                        ra_deg: target.ra_deg,
                        dec_deg: target.dec_deg,
                        rotation_deg: target.rotation_deg,
                        notes: None,
                        catalog_object_id: None,
                    });
                    added += 1;
                }
            }
        })
        .map_err(|error| profile::problem(&error))?;
    (outcome.added, outcome.replaced, outcome.kept) = (added, replaced, kept);
    if added + replaced > 0 {
        super::catalog::favorites_changed(core, id);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::is_network_path;

    #[test]
    fn network_paths_are_known_in_every_spelling() {
        for path in [
            r"\\nas\astro",
            "//nas/astro",
            r"\/nas/astro",
            r"/\nas\astro",
        ] {
            assert!(is_network_path(path), "{path}");
        }
        for path in [r"D:\astro", "/home/sam/astro", r"\astro", ""] {
            assert!(!is_network_path(path), "{path}");
        }
    }
}
