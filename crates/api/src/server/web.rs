// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Read-only web client on the daemon listener, while the web interface is switched on.
use axum::{
    Extension,
    body::Body,
    extract::{Request, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use ferrosky_app::web::WebInterface;
use ferrosky_files::FileBrowser;
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};
use tokio_util::io::ReaderStream;

/// Marks a request for the public web client; absent while the web interface is off.
#[derive(Clone)]
pub(crate) struct Root(pub PathBuf);

/// Mark requests outside the API as public web requests while the web interface is on.
pub(super) async fn mark(
    State(web): State<Arc<WebInterface>>,
    mut request: Request,
    next: Next,
) -> Response {
    if let Some(root) = web.served() {
        request.extensions_mut().insert(Root(root));
    }
    next.run(request).await
}

fn mime(name: &str) -> &'static str {
    match name
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("wasm") => "application/wasm",
        Some("webmanifest") => "application/manifest+json",
        Some("svg") => "image/svg+xml",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Whether the build tool put a content hash into the name, as Vite does in `assets`
/// (`index-CGSFlzW9.js`): such a file never changes. Names of plain words do not count.
fn hashed(path: &str) -> bool {
    let Some((stem, "js" | "css" | "woff2")) = path
        .strip_prefix("/assets/")
        .and_then(|name| name.rsplit_once('.'))
    else {
        return false;
    };
    stem.len().checked_sub(8).is_some_and(|at| {
        let (Some(name), Some(hash)) = (stem.get(..at), stem.get(at..)) else {
            return false;
        };
        name.ends_with('-')
            && hash.is_ascii()
            && hash
                .bytes()
                .any(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
    })
}

fn open(root: PathBuf, uri: &Uri, html: bool) -> Option<(std::fs::File, u64, &'static str)> {
    let raw = uri.path().strip_prefix('/')?;
    let decoded = percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .ok()?;
    let path = decoded.strip_suffix('/').unwrap_or(&decoded);
    if matches!(path.split('/').next(), Some("api" | "mcp"))
        || (!path.is_empty()
            && path.split('/').any(|part| {
                part.is_empty()
                    || part.starts_with('.')
                    || part.contains(['\\', ':'])
                    || part.chars().any(char::is_control)
            }))
    {
        return None;
    }
    let browser = FileBrowser::open_roots(&BTreeMap::from([("web".to_owned(), root)])).ok()?;
    let mut name = if path.is_empty() { "index.html" } else { path };
    let file = match browser.read("web", name) {
        Ok(file) => file,
        Err(e)
            if html
                && e.kind() == std::io::ErrorKind::NotFound
                && !path.rsplit('/').next()?.contains('.') =>
        {
            name = "index.html";
            browser.read("web", name).ok()?
        }
        Err(_) => return None,
    };
    let len = file.metadata().ok()?.len();
    Some((file, len, mime(name)))
}

pub(super) async fn serve(
    root: Option<Extension<Root>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Some(Extension(Root(root))) = root else {
        return super::fallback().await.into_response();
    };
    if !matches!(method, Method::GET | Method::HEAD) {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET,HEAD")],
        )
            .into_response();
    }
    let html = headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|v| {
            v.split(';')
                .next()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("text/html"))
        });
    let cache = if hashed(uri.path()) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    let Ok(Some((file, len, content_type))) =
        tokio::task::spawn_blocking(move || open(root, &uri, html)).await
    else {
        return super::fallback().await.into_response();
    };
    let stream = ReaderStream::new(tokio::fs::File::from_std(file));
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CONTENT_LENGTH, &len.to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, cache),
            // The rest of the policy is in the page of Ferrosky's own client, so that a client
            // from `[api] staticDir` can bring its own.
            (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'self'"),
        ],
        Body::from_stream(stream),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::hashed;

    #[test]
    fn only_names_with_a_content_hash_are_kept() {
        for name in [
            "index-CGSFlzW9.js",
            "act.svelte-DOHImo_H.js",
            "PluginPanels-CU-N5JyI.css",
        ] {
            assert!(hashed(&format!("/assets/{name}")), "{name}");
        }
        for path in [
            "/index-CGSFlzW9.js",
            "/assets/app-controls.js",
            "/assets/index.js",
            "/assets/photo-CGSFlzW9.png",
            "/assets/ä-CGSFlzü.js",
        ] {
            assert!(!hashed(path), "{path}");
        }
    }
}
