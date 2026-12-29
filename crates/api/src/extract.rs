// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Request extractors whose rejections are always problem documents.

use crate::problem::ApiProblem;
use axum::body::Bytes;
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use ferrosky_proto::{PageQuery, ProblemCode, ValidationErrorItem};
use serde::Serialize;
use serde::de::DeserializeOwned;
use std::time::Duration;

/// Maximum accepted `Prefer: wait` in seconds.
pub const MAX_WAIT_S: u64 = 60;

pub(crate) fn media_type(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| {
            v.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
        })
}

fn is_json(mt: &str) -> bool {
    mt == "application/json" || (mt.starts_with("application/") && mt.ends_with("+json"))
}

async fn read_body(req: Request) -> Result<Bytes, ApiProblem> {
    Bytes::from_request(req, &()).await.map_err(|e| {
        ApiProblem::new(ProblemCode::BadRequest, format!("cannot read body: {e}"))
            .with_reason("request-body-unreadable", &[])
    })
}

fn parse_json<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ApiProblem> {
    use serde_json::error::Category;
    let malformed = |e: &serde_json::Error| {
        ApiProblem::new(ProblemCode::BadRequest, format!("malformed JSON: {e}"))
            .with_reason("request-body-invalid", &[])
    };
    let mut body = serde_json::Deserializer::from_slice(bytes);
    let value = serde_path_to_error::deserialize(&mut body).map_err(|e| {
        if e.inner().classify() != Category::Data {
            return malformed(e.inner());
        }
        let text = e.inner().to_string();
        let message = text.rsplit_once(" at line ").map_or(&*text, |(m, _)| m);
        let item = ValidationErrorItem::new(json_pointer(e.path()), message);
        ApiProblem::new(
            ProblemCode::InvalidArgument,
            format!("invalid request body: {text}"),
        )
        .with_reason("request-body-invalid", &[])
        .with("errors", [item])
    })?;
    body.end().map_err(|e| malformed(&e))?;
    Ok(value)
}

/// JSON Pointer of the refused value.
fn json_pointer(path: &serde_path_to_error::Path) -> String {
    use serde_path_to_error::Segment;
    path.iter().fold(String::new(), |mut pointer, segment| {
        match segment {
            Segment::Seq { index } => {
                pointer.push('/');
                pointer.push_str(&index.to_string());
            }
            Segment::Map { key } => {
                pointer.push('/');
                pointer.push_str(&key.replace('~', "~0").replace('/', "~1"));
            }
            Segment::Enum { .. } | Segment::Unknown => {}
        }
        pointer
    })
}

/// JSON body extractor / response. Rejections: 415 for a wrong content type,
/// 400 `bad-request` for malformed JSON, 400 `invalid-argument` for a wrong shape.
#[derive(Debug, Clone, Copy, Default)]
pub struct Json<T>(pub T);

impl<S, T> FromRequest<S> for Json<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiProblem;

    async fn from_request(req: Request, _: &S) -> Result<Self, Self::Rejection> {
        match media_type(req.headers()) {
            Some(mt) if is_json(&mt) => {}
            other => {
                return Err(ApiProblem::new(
                    ProblemCode::UnsupportedMediaType,
                    format!(
                        "expected Content-Type application/json, got {}",
                        other.as_deref().unwrap_or("none")
                    ),
                )
                .with_reason("request-content-type-invalid", &[]));
            }
        }
        let bytes = read_body(req).await?;
        parse_json(&bytes).map(Json)
    }
}

impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        match serde_json::to_vec(&self.0) {
            Ok(v) => (
                [(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/json"),
                )],
                v,
            )
                .into_response(),
            Err(e) => {
                tracing::error!(error = %e, "response serialization failed");
                ApiProblem::new(ProblemCode::Internal, "internal error").into_response()
            }
        }
    }
}

/// Optional JSON body: an empty body is `None`; otherwise as [`Json`].
#[derive(Debug, Clone, Default)]
pub struct OptJson<T>(pub Option<T>);

impl<S, T> FromRequest<S> for OptJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiProblem;

    async fn from_request(req: Request, _: &S) -> Result<Self, Self::Rejection> {
        let has_type = media_type(req.headers()).is_some();
        if has_type && !media_type(req.headers()).is_some_and(|m| is_json(&m)) {
            return Err(ApiProblem::new(
                ProblemCode::UnsupportedMediaType,
                "expected Content-Type application/json",
            )
            .with_reason("request-content-type-invalid", &[]));
        }
        let bytes = read_body(req).await?;
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Ok(Self(None));
        }
        parse_json(&bytes).map(|v| Self(Some(v)))
    }
}

/// JSON Merge Patch body (RFC 7396); requires `application/merge-patch+json`.
#[derive(Debug, Clone)]
pub struct MergePatch(pub serde_json::Value);

impl<S: Send + Sync> FromRequest<S> for MergePatch {
    type Rejection = ApiProblem;

    async fn from_request(req: Request, _: &S) -> Result<Self, Self::Rejection> {
        if media_type(req.headers()).as_deref() != Some("application/merge-patch+json") {
            return Err(ApiProblem::new(
                ProblemCode::UnsupportedMediaType,
                "expected Content-Type application/merge-patch+json",
            )
            .with_reason("request-content-type-invalid", &[]));
        }
        let bytes = read_body(req).await?;
        let v: serde_json::Value = parse_json(&bytes)?;
        if !v.is_object() {
            return Err(ApiProblem::new(
                ProblemCode::InvalidArgument,
                "a merge patch must be a JSON object",
            )
            .with_reason("request-patch-not-object", &[]));
        }
        Ok(Self(v))
    }
}

/// Query string extractor with problem rejections (400 `bad-request`).
#[derive(Debug, Clone, Copy, Default)]
pub struct Query<T>(pub T);

impl<S, T> FromRequestParts<S> for Query<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiProblem;

    async fn from_request_parts(parts: &mut Parts, s: &S) -> Result<Self, Self::Rejection> {
        axum::extract::Query::<T>::from_request_parts(parts, s)
            .await
            .map(|q| Self(q.0))
            .map_err(|e| {
                ApiProblem::new(ProblemCode::BadRequest, e.body_text())
                    .with_reason("request-body-invalid", &[])
            })
    }
}

/// Path extractor with problem rejections (400 `bad-request`).
#[derive(Debug, Clone, Copy)]
pub struct Path<T>(pub T);

impl<S, T> FromRequestParts<S> for Path<T>
where
    T: DeserializeOwned + Send,
    S: Send + Sync,
{
    type Rejection = ApiProblem;

    async fn from_request_parts(parts: &mut Parts, s: &S) -> Result<Self, Self::Rejection> {
        axum::extract::Path::<T>::from_request_parts(parts, s)
            .await
            .map(|p| Self(p.0))
            .map_err(|e| {
                ApiProblem::new(ProblemCode::BadRequest, e.body_text())
                    .with_reason("request-body-invalid", &[])
            })
    }
}

/// `Prefer: wait=N` (seconds, capped at 60). `None` when absent or `wait=0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreferWait(pub Option<Duration>);

impl PreferWait {
    /// Parse the header map.
    pub fn parse(headers: &HeaderMap) -> Result<Self, ApiProblem> {
        let mut wait = None;
        for v in headers.get_all("prefer") {
            let s = v.to_str().map_err(|_| {
                ApiProblem::new(ProblemCode::BadRequest, "Prefer header is not valid text")
                    .with_reason("request-header-invalid", &[])
            })?;
            for pref in s.split(',') {
                let pref = pref.trim();
                if let Some(n) = pref
                    .strip_prefix("wait")
                    .and_then(|r| r.trim_start().strip_prefix('='))
                {
                    let n: u64 = n.trim().trim_matches('"').parse().map_err(|_| {
                        ApiProblem::new(
                            ProblemCode::InvalidArgument,
                            "Prefer: wait must be a non-negative integer number of seconds",
                        )
                        .with_reason("request-wait-invalid", &[])
                    })?;
                    wait = Some(n.min(MAX_WAIT_S));
                }
            }
        }
        Ok(Self(wait.filter(|n| *n > 0).map(Duration::from_secs)))
    }

    /// Value for the `Preference-Applied` response header when a wait was requested.
    #[must_use]
    pub fn applied_header(&self) -> Option<HeaderValue> {
        self.0
            .and_then(|d| HeaderValue::from_str(&format!("wait={}", d.as_secs())).ok())
    }
}

impl<S: Send + Sync> FromRequestParts<S> for PreferWait {
    type Rejection = ApiProblem;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        Self::parse(&parts.headers)
    }
}

/// `If-Match` precondition (optional). Holds the entity tag without quotes; `*` matches anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IfMatch(pub Option<String>);

impl IfMatch {
    /// Check against the current entity tag (given without quotes). Absent header passes.
    pub fn check(&self, current: &str) -> Result<(), ApiProblem> {
        match &self.0 {
            None => Ok(()),
            Some(t) if t == "*" || t == current => Ok(()),
            Some(_) => Err(ApiProblem::new(
                ProblemCode::PreconditionFailed,
                "If-Match does not match the current ETag",
            )
            .with_reason("etag-mismatch", &[])
            .with("currentEtag", current)),
        }
    }

    /// Quoted `ETag` header value for a tag.
    #[must_use]
    pub fn etag_header(tag: &str) -> HeaderValue {
        HeaderValue::from_str(&format!("\"{tag}\""))
            .unwrap_or_else(|_| HeaderValue::from_static("\"\""))
    }
}

impl<S: Send + Sync> FromRequestParts<S> for IfMatch {
    type Rejection = ApiProblem;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let Some(v) = parts.headers.get(header::IF_MATCH) else {
            return Ok(Self(None));
        };
        let s = v
            .to_str()
            .map_err(|_| {
                ApiProblem::new(ProblemCode::BadRequest, "invalid If-Match header")
                    .with_reason("request-if-match-invalid", &[])
            })?
            .trim();
        let s = s.strip_prefix("W/").unwrap_or(s);
        Ok(Self(Some(s.trim_matches('"').to_owned())))
    }
}

/// `?limit=&cursor=` extractor.
pub type PageParams = Query<PageQuery>;

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("prefer", HeaderValue::from_str(v).unwrap());
        h
    }

    #[test]
    fn prefer_wait() {
        assert_eq!(PreferWait::parse(&HeaderMap::new()).unwrap().0, None);
        assert_eq!(
            PreferWait::parse(&headers("wait=5")).unwrap().0,
            Some(Duration::from_secs(5))
        );
        assert_eq!(
            PreferWait::parse(&headers("respond-async, wait=600"))
                .unwrap()
                .0,
            Some(Duration::from_secs(60))
        );
        assert_eq!(PreferWait::parse(&headers("wait=0")).unwrap().0, None);
        assert!(PreferWait::parse(&headers("wait=abc")).is_err());
    }

    #[test]
    fn if_match() {
        assert!(IfMatch(None).check("a").is_ok());
        assert!(IfMatch(Some("a".into())).check("a").is_ok());
        assert!(IfMatch(Some("*".into())).check("a").is_ok());
        assert_eq!(
            IfMatch(Some("b".into())).check("a").unwrap_err().code(),
            ProblemCode::PreconditionFailed
        );
    }
}
