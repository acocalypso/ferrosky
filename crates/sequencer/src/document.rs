// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Versioned native sequence definitions. Runtime state lives separately.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashSet;
use utoipa::ToSchema;
use uuid::Uuid;

/// Discriminator of a native sequence file.
pub const FORMAT: &str = "ferrosky.sequence";

/// Current native document version.
pub const VERSION: u32 = 1;

/// Maximum encoded size of a native sequence.
pub const MAX_DOCUMENT_BYTES: usize = 8 * 1024 * 1024;
/// Maximum number of nodes, including attached conditions and triggers.
pub const MAX_DOCUMENT_NODES: usize = 16_384;
/// Maximum number of nodes on a path from the root to a leaf.
pub const MAX_DOCUMENT_DEPTH: usize = 48;

/// What a container does after its child uses up its attempts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ErrorBehavior {
    /// Stop the sequence and report the failure.
    #[default]
    Abort,
    /// Record the failure and continue with the next item.
    Continue,
    /// Record the failure and skip remaining items in the current container.
    SkipContainer,
    /// Skip the remaining acquisition items, run the root end area and report the failure.
    SkipToEnd,
}

/// Stable definition of one container, instruction, condition or trigger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(default, rename_all = "camelCase")]
pub struct Node {
    /// Stable identity assigned when the item is created.
    pub id: Uuid,
    /// Registry kind, such as `imaging.takeExposure`.
    pub kind: String,
    /// Whether this node is eligible to run.
    pub enabled: bool,
    /// How to handle an error after all attempts.
    pub error_behavior: ErrorBehavior,
    /// Maximum total attempts, including the first one.
    pub attempts: u16,
    /// Registry-defined parameters, including optional numeric expression objects.
    pub params: Map<String, Value>,
    /// Child instructions or containers in definition order.
    #[schema(no_recursion)]
    pub items: Vec<Node>,
    /// Conditions attached to the container.
    #[schema(no_recursion)]
    pub conditions: Vec<Node>,
    /// Triggers attached to the container.
    #[schema(no_recursion)]
    pub triggers: Vec<Node>,
}

impl Default for Node {
    fn default() -> Self {
        Self {
            id: Uuid::nil(),
            kind: String::new(),
            enabled: true,
            error_behavior: ErrorBehavior::Abort,
            attempts: 1,
            params: Map::new(),
            items: Vec::new(),
            conditions: Vec::new(),
            triggers: Vec::new(),
        }
    }
}

impl Node {
    /// Construct a fresh node with a `UUIDv7` and normal execution defaults.
    #[must_use]
    pub fn new(kind: impl Into<String>) -> Self {
        Self {
            id: Uuid::now_v7(),
            kind: kind.into(),
            ..Self::default()
        }
    }

    pub(crate) fn children(&self) -> impl Iterator<Item = &Node> {
        self.items
            .iter()
            .chain(&self.conditions)
            .chain(&self.triggers)
    }

    pub(crate) fn children_mut(&mut self) -> impl Iterator<Item = &mut Node> {
        self.items
            .iter_mut()
            .chain(&mut self.conditions)
            .chain(&mut self.triggers)
    }

    /// Find a definition by its stable ID.
    #[must_use]
    pub fn find(&self, id: Uuid) -> Option<&Self> {
        if self.id == id {
            Some(self)
        } else {
            self.children().find_map(|child| child.find(id))
        }
    }

    /// Find a definition by its stable ID for an in-place edit.
    #[must_use]
    pub fn find_mut(&mut self, id: Uuid) -> Option<&mut Self> {
        if self.id == id {
            Some(self)
        } else {
            self.children_mut().find_map(|child| child.find_mut(id))
        }
    }
}

/// Serializable definition stored as `*.ferroseq.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct SequenceDoc {
    /// Format discriminator.
    pub format: String,
    /// Native format version.
    pub version: u32,
    /// Root container and its children.
    pub root: Node,
}

/// Invalid or unsupported native document.
#[derive(Debug, thiserror::Error)]
pub enum DocumentError {
    /// Input could not be decoded as a native document.
    #[error("invalid sequence JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// This version does not support the format or version.
    #[error("unsupported sequence format '{format}' version {version}")]
    Format {
        /// Received format discriminator.
        format: String,
        /// Received format version.
        version: u32,
    },
    /// Document safety limit exceeded.
    #[error("sequence exceeds {limit}")]
    Limit {
        /// Human-readable limit.
        limit: &'static str,
    },
    /// Invalid or repeated node identity.
    #[error("sequence node id {0} is missing or repeated")]
    NodeId(Uuid),
    /// Node metadata is malformed.
    #[error("invalid metadata for node {0}")]
    Node(Uuid),
}

impl SequenceDoc {
    /// Wrap a root definition in the current native format.
    #[must_use]
    pub fn new(root: Node) -> Self {
        Self {
            format: FORMAT.into(),
            version: VERSION,
            root,
        }
    }

    /// Parse and validate a native sequence from bytes.
    ///
    /// # Errors
    /// Invalid JSON, unsupported format, duplicate IDs, or a size or depth limit was exceeded.
    pub fn from_json(bytes: &[u8]) -> Result<Self, DocumentError> {
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(DocumentError::Limit {
                limit: "the 8 MiB document size limit",
            });
        }
        let doc: Self = serde_json::from_slice(bytes)?;
        doc.validate()?;
        Ok(doc)
    }

    /// Check format, IDs, kind names and resource limits independently of the runtime registry.
    ///
    /// # Errors
    /// The format is unsupported, node metadata is invalid or a resource limit was exceeded.
    pub fn validate(&self) -> Result<(), DocumentError> {
        if self.format != FORMAT || self.version != VERSION {
            return Err(DocumentError::Format {
                format: self.format.clone(),
                version: self.version,
            });
        }
        let mut ids = HashSet::new();
        let mut pending = vec![(&self.root, 0)];
        while let Some((node, depth)) = pending.pop() {
            if depth >= MAX_DOCUMENT_DEPTH || ids.len() >= MAX_DOCUMENT_NODES {
                return Err(DocumentError::Limit {
                    limit: "the sequence node or depth limit",
                });
            }
            if node.id.is_nil() || !ids.insert(node.id) {
                return Err(DocumentError::NodeId(node.id));
            }
            if node.kind.is_empty()
                || node.kind.len() > 128
                || node.attempts == 0
                || !node
                    .kind
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            {
                return Err(DocumentError::Node(node.id));
            }
            pending.extend(node.children().map(|child| (child, depth + 1)));
        }
        Ok(())
    }

    /// Stable digest for conditional edits and detecting changed definitions.
    ///
    /// # Errors
    /// The document could not be serialized as JSON.
    pub fn revision(&self) -> Result<String, DocumentError> {
        use sha2::{Digest, Sha256};
        Ok(hex::encode(Sha256::digest(self.to_json()?)))
    }

    /// Encode within the native file size limit.
    ///
    /// # Errors
    /// The document cannot be encoded or exceeds the file size limit.
    pub fn to_json(&self) -> Result<Vec<u8>, DocumentError> {
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > MAX_DOCUMENT_BYTES {
            return Err(DocumentError::Limit {
                limit: "the 8 MiB document size limit",
            });
        }
        Ok(bytes)
    }
}
