// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Active sequence control and revision-checked tree editing.

use crate::{Client, ClientError};
use ferrosky_nina_import::{
    ImportResult,
    files::{ImportOutcome, ImportPreview, ImportRequest},
};
use ferrosky_proto::{Coordinates, Job, SequenceResume, SequenceResumeOffer};
use ferrosky_sequencer::{
    Node, SequenceDoc,
    advice::Advice,
    build::{ExposurePlan, SequenceSpec},
    editor::{Destination, Edit},
    registry::ItemType,
    runtime::{NodeState, SequenceNodeEvent, State},
    store::{Collection, StoredEntry},
};
use reqwest::{Method, RequestBuilder, header};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

/// A response with its HTTP entity tag for a subsequent conditional edit.
#[derive(Clone, Debug)]
pub struct VersionedSequence<T> {
    /// Decoded response.
    pub value: T,
    /// Entity tag exactly as returned by the daemon.
    pub etag: String,
}

/// Current definition and latest execution status of an item.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceNodeView {
    /// Current definition.
    pub node: Node,
    /// Status, if the item has run.
    pub state: Option<NodeState>,
}

/// The run state with the latest status of every item the run has reached.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceNodeStates {
    /// The run state at the same moment.
    #[serde(flatten)]
    pub run: State,
    /// Position in the event stream these statuses contain.
    pub last_seq: u64,
    /// Latest status per item.
    pub nodes: Vec<SequenceNodeEvent>,
}

/// Identity and new definition revision after a committed tree edit.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceEditResult {
    /// Affected node ID. Insert and duplicate return the newly assigned ID.
    pub id: Uuid,
    /// Revision of the updated definition.
    pub structure_revision: String,
}

/// Source of coordinates for a sequence target item.
#[derive(Clone, Debug)]
pub enum SequenceTarget {
    /// Explicit equatorial coordinates.
    Coordinates(Coordinates),
    /// Read the coordinates from a stored favourite.
    Favourite(Uuid),
    /// Resolve a catalogue identifier on the daemon.
    CatalogObject(String),
}

/// Time basis available to time-dependent sequence items.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SequenceTimeProvider {
    /// Stable identifier usable by time-aware forms.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Time zone description.
    pub time_zone: Option<String>,
}

impl Client {
    /// Poll the lightweight status of the loaded sequence.
    pub async fn sequencer_state(&self) -> Result<State, ClientError> {
        self.get_json("/sequencer/state").await
    }

    /// Fetch the active native sequence tree with its entity tag.
    pub async fn sequencer_tree(&self) -> Result<VersionedSequence<SequenceDoc>, ClientError> {
        let request = self.req(Method::GET, "/sequencer/tree", Some(self.inner.timeout))?;
        self.versioned_sequence(request).await
    }

    /// Fetch the likely mistakes in the loaded sequence. They do not keep it from starting.
    pub async fn sequencer_advice(&self) -> Result<Vec<Advice>, ClientError> {
        self.get_json("/sequencer/advice").await
    }

    /// Fetch the statuses of all items the run has reached.
    pub async fn sequencer_node_states(&self) -> Result<SequenceNodeStates, ClientError> {
        self.get_json("/sequencer/nodes").await
    }

    /// Fetch one node and its independent status.
    pub async fn sequencer_node(
        &self,
        id: Uuid,
    ) -> Result<VersionedSequence<SequenceNodeView>, ClientError> {
        let request = self.req(
            Method::GET,
            &format!("/sequencer/nodes/{id}"),
            Some(self.inner.timeout),
        )?;
        self.versioned_sequence(request).await
    }

    /// Fetch the sequence item catalogue, including parameter schemas and availability.
    pub async fn sequence_item_types(&self) -> Result<Vec<ItemType>, ClientError> {
        self.get_json("/sequencer/item-types").await
    }

    /// Fetch one registered sequence type by its stable kind.
    pub async fn sequence_item_type(&self, kind: &str) -> Result<ItemType, ClientError> {
        if kind.is_empty()
            || kind == "."
            || kind == ".."
            || !kind
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
        {
            return Err(ClientError::InvalidUrl("invalid sequence kind".into()));
        }
        self.get_json(&format!("/sequencer/item-types/{kind}"))
            .await
    }

    /// Load a native document while the runner is idle.
    pub async fn sequencer_load(
        &self,
        document: &SequenceDoc,
        etag: Option<&str>,
    ) -> Result<VersionedSequence<State>, ClientError> {
        self.load_sequence_source(document, etag).await
    }

    /// Load a saved sequence by its library ID.
    pub async fn sequencer_load_saved(
        &self,
        id: Uuid,
        etag: Option<&str>,
    ) -> Result<VersionedSequence<State>, ClientError> {
        self.load_sequence_source(&json!({"id": id}), etag).await
    }

    async fn load_sequence_source<T: serde::Serialize + ?Sized>(
        &self,
        document: &T,
        etag: Option<&str>,
    ) -> Result<VersionedSequence<State>, ClientError> {
        let request = self
            .req(Method::POST, "/sequencer/load", Some(self.inner.timeout))?
            .json(document);
        self.versioned_sequence(with_match(request, etag)).await
    }

    /// Start a daemon-owned sequence job. Long runs survive client disconnects.
    pub async fn sequencer_start(
        &self,
        skip_validation: bool,
        wait: Option<Duration>,
    ) -> Result<Job, ClientError> {
        self.post_job(
            "/sequencer/start",
            &json!({"skipValidation": skip_validation}),
            wait,
        )
        .await
    }

    /// The run that a restart of the daemon interrupted, if it can be continued.
    pub async fn sequencer_resume_offer(&self) -> Result<Option<SequenceResumeOffer>, ClientError> {
        let resume: SequenceResume = self.get_json("/sequencer/resume").await?;
        Ok(resume.offer)
    }

    /// Continue the interrupted run: the daemon connects its equipment, returns to the target
    /// and goes on with the interrupted item.
    pub async fn sequencer_resume(&self, wait: Option<Duration>) -> Result<Job, ClientError> {
        self.post_job("/sequencer/resume", &json!({}), wait).await
    }

    /// Discard the interrupted run.
    pub async fn sequencer_resume_discard(&self) -> Result<(), ClientError> {
        let request = self.req(
            Method::DELETE,
            "/sequencer/resume",
            Some(self.inner.timeout),
        )?;
        self.send(request).await.map(|_| ())
    }

    /// Ask the running sequence to stop and release its device resources.
    pub async fn sequencer_stop(&self) -> Result<(), ClientError> {
        self.send_sequence_unit("/sequencer/stop", &json!({})).await
    }

    /// Clear the run status and keep the loaded definition.
    pub async fn sequencer_reset(&self) -> Result<(), ClientError> {
        self.send_sequence_unit("/sequencer/reset", &json!({}))
            .await
    }

    /// Skip one active branch and cancel its jobs.
    pub async fn sequencer_skip(&self, id: Uuid) -> Result<(), ClientError> {
        self.send_sequence_unit("/sequencer/skip", &json!({"id": id}))
            .await
    }

    /// Clear the latest terminal status of a node without editing its definition.
    pub async fn sequencer_reset_node(&self, id: Uuid) -> Result<(), ClientError> {
        self.send_sequence_unit(&format!("/sequencer/nodes/{id}/reset-status"), &json!({}))
            .await
    }

    /// Apply one tree edit with an optional expected entity tag.
    pub async fn sequencer_edit(
        &self,
        edit: &Edit,
        etag: Option<&str>,
    ) -> Result<VersionedSequence<SequenceEditResult>, ClientError> {
        let timeout = Some(self.inner.timeout);
        let request = match edit {
            Edit::Patch(id, patch) => self
                .req(Method::PATCH, &format!("/sequencer/nodes/{id}"), timeout)?
                .json(patch),
            Edit::Replace(id, node) => self
                .req(Method::PUT, &format!("/sequencer/nodes/{id}"), timeout)?
                .json(node),
            Edit::Insert(destination, node) => self
                .req(
                    Method::POST,
                    &format!("/sequencer/nodes/{}/children", destination.parent),
                    timeout,
                )?
                .json(&json!({"list": destination.list, "index": destination.index, "node": node})),
            Edit::Move(id, destination) => self.sequence_relocate(*id, "move", destination)?,
            Edit::Duplicate(id, destination) => {
                self.sequence_relocate(*id, "duplicate", destination)?
            }
            Edit::Remove(id) => {
                self.req(Method::DELETE, &format!("/sequencer/nodes/{id}"), timeout)?
            }
        };
        self.versioned_sequence(with_match(request, etag)).await
    }

    /// Convert a N.I.N.A. document and return a native definition and conversion report.
    pub async fn sequence_import_nina(&self, source: &Value) -> Result<ImportResult, ClientError> {
        self.send_json(Method::POST, "/sequences/import/nina", source)
            .await
    }

    /// Read a N.I.N.A. profile, horizon file or target list and say what would be taken.
    pub async fn nina_import_preview(
        &self,
        request: &ImportRequest,
    ) -> Result<ImportPreview, ClientError> {
        self.send_json(Method::POST, "/import/nina/preview", request)
            .await
    }

    /// Apply a previewed file: a new profile, the horizon or saved targets.
    pub async fn nina_import_apply(
        &self,
        request: &ImportRequest,
    ) -> Result<ImportOutcome, ClientError> {
        self.send_json(Method::POST, "/import/nina/apply", request)
            .await
    }

    /// Build a native sequence from targets, exposure plans and options without loading or
    /// saving it. The same builder is available offline as [`ferrosky_sequencer::build::build`].
    pub async fn sequence_build(&self, spec: &SequenceSpec) -> Result<SequenceDoc, ClientError> {
        self.send_json(Method::POST, "/sequences/build", spec).await
    }

    /// List the stored exposure-plan presets with their decoded plans.
    pub async fn sequence_plan_presets(
        &self,
    ) -> Result<Vec<(StoredEntry, ExposurePlan)>, ClientError> {
        let entries = self.sequence_library(Collection::Plans).await?;
        Ok(entries
            .into_iter()
            .filter_map(|entry| {
                let plan = serde_json::from_value(entry.data.clone()).ok()?;
                Some((entry, plan))
            })
            .collect())
    }

    /// Save a new exposure-plan preset.
    pub async fn sequence_plan_preset_create(
        &self,
        name: &str,
        plan: &ExposurePlan,
    ) -> Result<VersionedSequence<StoredEntry>, ClientError> {
        let data =
            serde_json::to_value(plan).map_err(|error| ClientError::Decode(error.to_string()))?;
        self.sequence_library_create(Collection::Plans, name, &data)
            .await
    }

    /// Replace an exposure-plan preset, optionally only if it still has the supplied tag.
    pub async fn sequence_plan_preset_replace(
        &self,
        id: Uuid,
        name: &str,
        plan: &ExposurePlan,
        etag: Option<&str>,
    ) -> Result<VersionedSequence<StoredEntry>, ClientError> {
        let data =
            serde_json::to_value(plan).map_err(|error| ClientError::Decode(error.to_string()))?;
        self.sequence_library_replace(Collection::Plans, id, name, &data, etag)
            .await
    }

    /// List the saved documents, templates, reusable targets or plan presets in one collection.
    pub async fn sequence_library(
        &self,
        collection: Collection,
    ) -> Result<Vec<StoredEntry>, ClientError> {
        self.get_json(collection_url(collection)).await
    }

    /// Read one saved item with an entity tag for subsequent edits.
    pub async fn sequence_library_item(
        &self,
        collection: Collection,
        id: Uuid,
    ) -> Result<VersionedSequence<StoredEntry>, ClientError> {
        let path = format!("{}/{id}", collection_url(collection));
        self.versioned_sequence(self.req(Method::GET, &path, Some(self.inner.timeout))?)
            .await
    }

    /// Save a new item in a library collection.
    pub async fn sequence_library_create(
        &self,
        collection: Collection,
        name: &str,
        data: &Value,
    ) -> Result<VersionedSequence<StoredEntry>, ClientError> {
        let request = self
            .req(
                Method::POST,
                collection_url(collection),
                Some(self.inner.timeout),
            )?
            .json(&json!({"name": name, "data": data}));
        self.versioned_sequence(request).await
    }

    /// Replace a saved item. Supply its last entity tag to reject concurrent changes.
    pub async fn sequence_library_replace(
        &self,
        collection: Collection,
        id: Uuid,
        name: &str,
        data: &Value,
        etag: Option<&str>,
    ) -> Result<VersionedSequence<StoredEntry>, ClientError> {
        let path = format!("{}/{id}", collection_url(collection));
        let request = self
            .req(Method::PUT, &path, Some(self.inner.timeout))?
            .json(&json!({"name": name, "data": data}));
        self.versioned_sequence(with_match(request, etag)).await
    }

    /// Delete one item, optionally only if it still has the supplied tag.
    pub async fn sequence_library_delete(
        &self,
        collection: Collection,
        id: Uuid,
        etag: Option<&str>,
    ) -> Result<(), ClientError> {
        let path = format!("{}/{id}", collection_url(collection));
        let request = self.req(Method::DELETE, &path, Some(self.inner.timeout))?;
        self.send(with_match(request, etag)).await.map(|_| ())
    }

    /// Get the available time bases from the daemon.
    pub async fn sequencer_time_providers(&self) -> Result<Vec<SequenceTimeProvider>, ClientError> {
        self.get_json("/sequencer/time-providers").await
    }

    /// Change the coordinates of a target-bearing sequence item.
    pub async fn sequencer_target(
        &self,
        node_id: Uuid,
        source: &SequenceTarget,
        name: Option<&str>,
        etag: Option<&str>,
    ) -> Result<VersionedSequence<SequenceEditResult>, ClientError> {
        let body = match source {
            SequenceTarget::Coordinates(target) => {
                json!({"nodeId": node_id, "target": target, "name": name})
            }
            SequenceTarget::Favourite(id) => {
                json!({"nodeId": node_id, "favoriteId": id, "name": name})
            }
            SequenceTarget::CatalogObject(id) => {
                json!({"nodeId": node_id, "catalogObjectId": id, "name": name})
            }
        };
        let request = self
            .req(Method::PUT, "/sequencer/target", Some(self.inner.timeout))?
            .json(&body);
        self.versioned_sequence(with_match(request, etag)).await
    }

    fn sequence_relocate(
        &self,
        id: Uuid,
        action: &str,
        destination: &Destination,
    ) -> Result<RequestBuilder, ClientError> {
        Ok(self
            .req(
                Method::POST,
                &format!("/sequencer/nodes/{id}/{action}"),
                Some(self.inner.timeout),
            )?
            .json(destination))
    }

    async fn send_sequence_unit(&self, path: &str, body: &Value) -> Result<(), ClientError> {
        self.send(
            self.req(Method::POST, path, Some(self.inner.timeout))?
                .json(body),
        )
        .await
        .map(|_| ())
    }

    async fn versioned_sequence<T: DeserializeOwned>(
        &self,
        request: RequestBuilder,
    ) -> Result<VersionedSequence<T>, ClientError> {
        let response = self.send(request).await?;
        let etag = response
            .headers()
            .get(header::ETAG)
            .and_then(|value| value.to_str().ok())
            .ok_or_else(|| ClientError::Decode("sequence response has no usable ETag".into()))?
            .to_owned();
        Ok(VersionedSequence {
            value: Self::decode(response).await?,
            etag,
        })
    }
}

fn with_match(request: RequestBuilder, etag: Option<&str>) -> RequestBuilder {
    if let Some(etag) = etag {
        request.header(header::IF_MATCH, etag)
    } else {
        request
    }
}

const fn collection_url(collection: Collection) -> &'static str {
    match collection {
        Collection::Sequences => "/sequences",
        Collection::Templates => "/sequences/templates",
        Collection::Targets => "/sequences/targets",
        Collection::Plans => "/sequences/plans",
    }
}
