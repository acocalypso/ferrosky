// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Host-driven children use the same optimistic publication as live edits.

use super::{CancellationToken, ExecutionError, Node, Sequencer, item_paths, locate};
use std::sync::Arc;

impl super::Live {
    /// Retained execution history must never turn into authored work on save or preflight.
    pub(super) fn authored(&self) -> Arc<super::SequenceDoc> {
        fn strip(node: &mut Node, emitted: &super::HashSet<uuid::Uuid>) {
            node.items.retain(|child| !emitted.contains(&child.id));
            for child in node.items.iter_mut().chain(&mut node.triggers) {
                strip(child, emitted);
            }
        }
        let mut doc = Arc::clone(&self.doc);
        if !self.emitted.is_empty() {
            strip(&mut Arc::make_mut(&mut doc).root, &self.emitted);
        }
        doc
    }
}

impl Sequencer {
    pub(super) async fn emit_next(
        &self,
        container: &Node,
        cancel: &CancellationToken,
    ) -> Result<bool, ExecutionError> {
        let next = tokio::select! {
            biased;
            () = cancel.cancelled() => return Ok(false),
            next = self.host.next_child(container,cancel) => next?,
        };
        let Some(child) = next else { return Ok(false) };
        let retain = self.host.retain_children(container).max(1);
        loop {
            let (doc, generation, prune, validate) = {
                let live = self.live.read();
                let Some(parent) = live
                    .item_paths
                    .get(&container.id)
                    .and_then(|path| locate(&live.doc.root, path))
                else {
                    return Ok(false);
                };
                // Existing emitted children have already returned. Never evict
                // authored children or a live edit that is still pending.
                let history = parent
                    .node
                    .items
                    .iter()
                    .filter(|item| {
                        live.emitted.contains(&item.id) && !live.active.contains_key(&item.id)
                    })
                    .map(|item| item.id)
                    .collect::<Vec<_>>();
                let prune = history.len().saturating_sub(retain - 1);
                (
                    Arc::clone(&live.doc),
                    live.generation,
                    history
                        .into_iter()
                        .take(prune)
                        .collect::<std::collections::HashSet<_>>(),
                    live.validate_edits,
                )
            };
            let mut candidate = (*doc).clone();
            let parent = candidate
                .root
                .find_mut(container.id)
                .ok_or("missing dynamic container")?;
            parent.items.retain(|item| !prune.contains(&item.id));
            parent.items.push(child.clone());
            candidate.validate().map_err(|e| e.to_string())?;
            let paths = item_paths(&candidate.root);
            if validate {
                self.validate_edit(&candidate.root, &paths, child.id, None)?;
            }
            let revision = candidate.revision().map_err(|e| e.to_string())?;
            let mut live = self.live.write();
            if cancel.is_cancelled() {
                return Ok(false);
            }
            if live.generation != generation {
                continue;
            }
            live.emitted.retain(|id| paths.contains_key(id));
            live.emitted.insert(child.id);
            if !prune.is_empty() {
                live.nodes.retain(|id, _| paths.contains_key(id));
                live.first_parent.retain(|id, _| paths.contains_key(id));
            }
            live.item_paths = paths;
            live.generation = live.generation.wrapping_add(1);
            live.state.structure_revision = revision;
            live.doc = Arc::new(candidate);
            return Ok(true);
        }
    }
}
