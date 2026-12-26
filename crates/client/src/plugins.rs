// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plugins (`/plugins/*`, API.md section 22): one typed method per route.

use crate::{Client, ClientError, RawOutcome};
use bytes::Bytes;
use ferrosky_proto::{
    Job, PluginCatalogDto, PluginDto, PluginInstallRequest, PluginListDto, PluginLogsDto,
    PluginUiDto, PluginUpdateRequest,
};
use reqwest::Method;
use std::time::Duration;

/// An archive to upload with its minisign signature (`plugin install --archive`).
#[derive(Clone, Debug)]
pub struct PluginUpload {
    /// File name sent with the archive part (informational).
    pub file_name: String,
    /// The archive bytes (`.tar.gz` or `.zip`, at most 256 MiB).
    pub archive: Bytes,
    /// The text of the archive's `.minisig` file.
    pub signature: String,
    /// The author's minisign public key; needed for an id that is not in the catalogue.
    pub public_key: Option<String>,
    /// Enable and start the plugin after installing (install only; default true).
    pub enable: bool,
}

/// Build a `multipart/form-data` body; returns the content type and the body.
fn multipart(upload: &PluginUpload) -> (String, Bytes) {
    let boundary = format!("ferrosky-{}", uuid::Uuid::new_v4().simple());
    let mut body = Vec::with_capacity(upload.archive.len() + upload.signature.len() + 1024);
    let file_name: String = upload
        .file_name
        .chars()
        .filter(|c| !matches!(c, '"' | '\r' | '\n' | '\\'))
        .collect();
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"archive\"; \
             filename=\"{file_name}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&upload.archive);
    let mut text = |name: &str, value: &str| {
        body.extend_from_slice(
            format!(
                "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}"
            )
            .as_bytes(),
        );
    };
    text("signature", &upload.signature);
    if let Some(key) = &upload.public_key {
        text("publicKey", key);
    }
    text("enable", if upload.enable { "true" } else { "false" });
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    (
        format!("multipart/form-data; boundary={boundary}"),
        Bytes::from(body),
    )
}

fn accept_query(accept_permissions: bool) -> &'static str {
    if accept_permissions {
        "?acceptPermissions=true"
    } else {
        ""
    }
}

impl Client {
    /// `GET /plugins`: installed plugins, sorted by id.
    pub async fn list_plugins(&self) -> Result<PluginListDto, ClientError> {
        self.get_json("/plugins").await
    }

    /// `GET /plugins/{id}`: one installed plugin.
    pub async fn plugin(&self, id: &str) -> Result<PluginDto, ClientError> {
        self.get_json(&format!("/plugins/{id}")).await
    }

    /// `GET /plugins/catalog`: the cached catalogue index (`cached: false` and no entries
    /// without one). `refresh` (control scope) downloads it again. Without a configured catalogue
    /// that is refused with reason `plugin-catalog-unavailable`.
    pub async fn plugin_catalog(&self, refresh: bool) -> Result<PluginCatalogDto, ClientError> {
        self.get_json(if refresh {
            "/plugins/catalog?refresh=true"
        } else {
            "/plugins/catalog"
        })
        .await
    }

    /// `POST /plugins/install` (admin) from the catalogue: starts the `plugin.install` job.
    /// Without `accept_permissions` the job waits for the permission prompt
    /// (`POST /prompts/{id}/answer`, option 0 installs).
    pub async fn install_plugin(
        &self,
        request: &PluginInstallRequest,
        accept_permissions: bool,
    ) -> Result<Job, ClientError> {
        self.send_json(
            Method::POST,
            &format!("/plugins/install{}", accept_query(accept_permissions)),
            request,
        )
        .await
    }

    /// `POST /plugins/install` (admin) with an uploaded archive and its signature
    /// (`multipart/form-data`): starts the `plugin.install` job.
    pub async fn upload_plugin(
        &self,
        upload: &PluginUpload,
        accept_permissions: bool,
    ) -> Result<Job, ClientError> {
        self.send_upload(
            &format!("/plugins/install{}", accept_query(accept_permissions)),
            upload,
        )
        .await
    }

    /// `POST /plugins/{id}/update` (admin) from the catalogue: the given version, or the newest
    /// compatible release. Starts the `plugin.update` job, which keeps the previous version.
    pub async fn update_plugin(
        &self,
        id: &str,
        request: &PluginUpdateRequest,
        accept_permissions: bool,
    ) -> Result<Job, ClientError> {
        self.send_json(
            Method::POST,
            &format!("/plugins/{id}/update{}", accept_query(accept_permissions)),
            request,
        )
        .await
    }

    /// `POST /plugins/{id}/update` (admin) with an uploaded archive and its signature.
    pub async fn upload_plugin_update(
        &self,
        id: &str,
        upload: &PluginUpload,
        accept_permissions: bool,
    ) -> Result<Job, ClientError> {
        self.send_upload(
            &format!("/plugins/{id}/update{}", accept_query(accept_permissions)),
            upload,
        )
        .await
    }

    async fn send_upload(&self, path: &str, upload: &PluginUpload) -> Result<Job, ClientError> {
        let (content_type, body) = multipart(upload);
        // No overall timeout: the archive may be large.
        let rb = self
            .req(Method::POST, path, None)?
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(body);
        Self::decode(self.send(rb).await?).await
    }

    /// `POST /plugins/{id}/rollback` (admin): starts the `plugin.rollback` job.
    pub async fn rollback_plugin(&self, id: &str) -> Result<Job, ClientError> {
        self.send_json(
            Method::POST,
            &format!("/plugins/{id}/rollback"),
            &serde_json::json!({}),
        )
        .await
    }

    /// `DELETE /plugins/{id}` (admin): starts the `plugin.remove` job. The plugin data and logs
    /// stay.
    pub async fn remove_plugin(&self, id: &str) -> Result<Job, ClientError> {
        let rb = self.req(
            Method::DELETE,
            &format!("/plugins/{id}"),
            Some(self.inner.timeout),
        )?;
        Self::decode(self.send(rb).await?).await
    }

    async fn plugin_action(&self, id: &str, action: &str) -> Result<PluginDto, ClientError> {
        let rb = self.req(
            Method::POST,
            &format!("/plugins/{id}/{action}"),
            Some(self.inner.timeout.max(Duration::from_secs(15))),
        )?;
        Self::decode(self.send(rb).await?).await
    }

    /// `POST /plugins/{id}/enable` (admin): enable (persisted) and start.
    pub async fn enable_plugin(&self, id: &str) -> Result<PluginDto, ClientError> {
        self.plugin_action(id, "enable").await
    }

    /// `POST /plugins/{id}/disable` (admin): disable (persisted) and stop.
    pub async fn disable_plugin(&self, id: &str) -> Result<PluginDto, ClientError> {
        self.plugin_action(id, "disable").await
    }

    /// `POST /plugins/{id}/start` (control): start without changing `enabled`.
    pub async fn start_plugin(&self, id: &str) -> Result<PluginDto, ClientError> {
        self.plugin_action(id, "start").await
    }

    /// `POST /plugins/{id}/stop` (control): stop without changing `enabled`; revokes the
    /// plugin's token.
    pub async fn stop_plugin(&self, id: &str) -> Result<PluginDto, ClientError> {
        self.plugin_action(id, "stop").await
    }

    /// `GET /plugins/{id}/logs?tail=N`: the last lines of the plugin's log.
    pub async fn plugin_logs(
        &self,
        id: &str,
        tail: Option<usize>,
    ) -> Result<PluginLogsDto, ClientError> {
        let path = match tail {
            Some(n) => format!("/plugins/{id}/logs?tail={n}"),
            None => format!("/plugins/{id}/logs"),
        };
        self.get_json(&path).await
    }

    /// `GET /plugins/{id}/ui`: the declarative panels the running plugin registered.
    pub async fn plugin_ui(&self, id: &str) -> Result<PluginUiDto, ClientError> {
        self.get_json(&format!("/plugins/{id}/ui")).await
    }

    /// `GET|POST|PUT|PATCH|DELETE /plugins/{id}/api/{path}`: call a route of the plugin.
    /// `path` is relative to `/plugins/{id}/api` and already encoded (a query may follow). The
    /// answer comes back whatever its status; problems of the daemon (`403`, `404`,
    /// `502 plugin-unavailable`) are problem documents.
    pub async fn plugin_api(
        &self,
        method: Method,
        id: &str,
        path: &str,
        body: Option<(&str, Bytes)>,
    ) -> Result<RawOutcome, ClientError> {
        let path = format!("/plugins/{id}/api/{}", path.trim_start_matches('/'));
        self.outcome(
            method,
            &path,
            &[],
            body,
            self.inner.timeout.max(Duration::from_secs(35)),
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipart_has_every_part() {
        let (ct, body) = multipart(&PluginUpload {
            file_name: "x\".tar.gz".into(),
            archive: Bytes::from_static(b"ARCHIVE"),
            signature: "untrusted comment: x\nSIG".into(),
            public_key: Some("KEY".into()),
            enable: false,
        });
        let boundary = ct.split("boundary=").nth(1).unwrap();
        let text = String::from_utf8_lossy(&body);
        assert!(text.starts_with(&format!("--{boundary}\r\n")));
        assert!(text.contains("filename=\"x.tar.gz\""));
        assert!(text.contains("\r\n\r\nARCHIVE\r\n"));
        assert!(text.contains("name=\"signature\"\r\n\r\nuntrusted comment: x\nSIG"));
        assert!(text.contains("name=\"publicKey\"\r\n\r\nKEY"));
        assert!(text.contains("name=\"enable\"\r\n\r\nfalse"));
        assert!(text.ends_with(&format!("--{boundary}--\r\n")));
    }
}
