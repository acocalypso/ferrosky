// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Resolve stored templates when a sequence is explicitly loaded.

use ferrosky_sequencer::{
    MAX_DOCUMENT_BYTES, MAX_DOCUMENT_DEPTH, MAX_DOCUMENT_NODES, Node, SequenceDoc,
    store::{Collection, SequenceStore, StoreError},
};
use futures::future::BoxFuture;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, hash_map::Entry};
use uuid::{Builder, Uuid};

use super::{document_problem, library::store_problem};
use crate::problem::{ApiProblem, ApiResult};

pub(super) async fn materialize(
    store: &SequenceStore,
    mut document: SequenceDoc,
) -> ApiResult<SequenceDoc> {
    document
        .validate()
        .map_err(|error| document_problem(&error))?;
    discard_materialized(&mut document.root);
    let bytes = document
        .to_json()
        .map_err(|error| document_problem(&error))?
        .len();
    let nodes = node_count(&document.root);
    let mut resolver = Resolver {
        store,
        bytes,
        nodes,
        templates: HashMap::new(),
    };
    resolver
        .visit(&mut document.root, &mut Vec::new(), 0)
        .await?;
    document
        .validate()
        .map_err(|error| document_problem(&error))?;
    Ok(document)
}

struct Resolver<'a> {
    store: &'a SequenceStore,
    bytes: usize,
    nodes: usize,
    templates: HashMap<Uuid, Template>,
}

struct Template {
    root: Node,
    bytes: usize,
    nodes: usize,
}

impl Resolver<'_> {
    fn visit<'a>(
        &'a mut self,
        node: &'a mut Node,
        active: &'a mut Vec<Uuid>,
        depth: usize,
    ) -> BoxFuture<'a, ApiResult<()>> {
        Box::pin(async move {
            if depth >= MAX_DOCUMENT_DEPTH {
                return Err(invalid(
                    "linked templates exceed the sequence nesting limit",
                ));
            }
            if !node.enabled {
                return Ok(());
            }
            if node.kind == "container.linkedTemplate" {
                let id = node
                    .params
                    .get("templateId")
                    .and_then(Value::as_str)
                    .and_then(|value| Uuid::parse_str(value).ok())
                    .ok_or_else(|| {
                        invalid(format!(
                            "linked template node {} requires a stored templateId UUID",
                            node.id
                        ))
                    })?;
                if active.contains(&id) {
                    return Err(invalid(format!(
                        "linked template cycle through template {id}"
                    )));
                }
                let mut root = self.graft(node.id, id).await?;
                active.push(id);
                let compiled = self.visit(&mut root, active, depth + 1).await;
                active.pop();
                compiled?;
                node.items.push(root);
            } else {
                for child in &mut node.items {
                    self.visit(child, active, depth + 1).await?;
                }
            }
            for child in node.conditions.iter_mut().chain(&mut node.triggers) {
                self.visit(child, active, depth + 1).await?;
            }
            Ok(())
        })
    }

    async fn graft(&mut self, link: Uuid, id: Uuid) -> ApiResult<Node> {
        let template = match self.templates.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(read_template(self.store, id).await?),
        };
        // A linked template replaces an empty items array with one root. The root's
        // serialized size is the exact added bytes before nested links are expanded.
        self.bytes += template.bytes;
        self.nodes += template.nodes;
        if self.bytes > MAX_DOCUMENT_BYTES || self.nodes > MAX_DOCUMENT_NODES {
            return Err(invalid(
                "linked templates exceed the sequence size or node limit",
            ));
        }
        let mut root = template.root.clone();
        rekey(&mut root, link, id);
        Ok(root)
    }
}

async fn read_template(store: &SequenceStore, id: Uuid) -> ApiResult<Template> {
    let entry = store
        .get(Collection::Templates, id)
        .await
        .map_err(|error| {
            if matches!(error, StoreError::NotFound(_)) {
                invalid(format!(
                    "linked template {id} is not in the sequence library"
                ))
            } else {
                store_problem(error)
            }
        })?;
    let mut document: SequenceDoc = serde_json::from_value(entry.data)
        .map_err(|error| invalid(format!("invalid stored template {id}: {error}")))?;
    discard_materialized(&mut document.root);
    let bytes = serde_json::to_vec(&document.root)
        .map_err(|error| invalid(format!("cannot encode stored template {id}: {error}")))?
        .len();
    let nodes = node_count(&document.root);
    Ok(Template {
        root: document.root,
        bytes,
        nodes,
    })
}

fn discard_materialized(node: &mut Node) {
    if node.enabled {
        if node.kind == "container.linkedTemplate" {
            node.items.clear();
        }
        for child in node
            .items
            .iter_mut()
            .chain(&mut node.conditions)
            .chain(&mut node.triggers)
        {
            discard_materialized(child);
        }
    }
}

fn node_count(node: &Node) -> usize {
    1 + node
        .items
        .iter()
        .chain(&node.conditions)
        .chain(&node.triggers)
        .map(node_count)
        .sum::<usize>()
}

fn rekey(node: &mut Node, link: Uuid, template: Uuid) {
    let mut hash = Sha256::new();
    hash.update(b"ferrosky.linkedTemplate.v1");
    hash.update(link.as_bytes());
    hash.update(template.as_bytes());
    hash.update(node.id.as_bytes());
    let digest = hash.finalize();
    let mut id = [0; 16];
    id.copy_from_slice(&digest[..16]);
    node.id = Builder::from_custom_bytes(id).into_uuid();
    for child in node
        .items
        .iter_mut()
        .chain(&mut node.conditions)
        .chain(&mut node.triggers)
    {
        rekey(child, link, template);
    }
}

fn invalid(message: impl Into<String>) -> ApiProblem {
    ApiProblem::validation_one("/root", message)
}
