// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Plugins: the page that manages them, and the panels of the running ones.

pub(crate) mod manager;
mod panels;

use ferrosky_client::{Client, ClientError};
use ferrosky_plugin_meta::panel::{Placement, parse_panels};
use serde_json::Value;
use std::time::{Duration, Instant};

pub(crate) use panels::{Update as PanelUpdate, View};

/// How long to wait after a failed reading of the panels.
const RETRY: Duration = Duration::from_secs(15);

/// Names one panel while the program runs. A plugin that comes back with another description of
/// the panel gets a new one, so a late answer never reaches the wrong item.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PanelId(u64);

/// The panels of one plugin as the daemon describes them.
pub(crate) struct Described {
    id: String,
    name: String,
    panels: Vec<Value>,
}

#[cfg(test)]
impl Described {
    pub(crate) fn new(id: &str, name: &str, panels: Vec<Value>) -> Self {
        Self {
            id: id.to_owned(),
            name: name.to_owned(),
            panels,
        }
    }
}

/// Read the panels of all running plugins.
pub(crate) async fn load(client: Client) -> Result<Vec<Described>, Failure> {
    let mut found = Vec::new();
    for plugin in client.list_plugins().await?.items {
        // A plugin that does not run has registered nothing.
        let shows = plugin
            .registered
            .as_ref()
            .is_some_and(|registered| !registered.panels.is_empty());
        if !shows {
            continue;
        }
        // It can stop between the two calls; the event of that starts another reading.
        if let Ok(ui) = client.plugin_ui(&plugin.id).await {
            found.push(Described {
                id: plugin.id,
                name: plugin.name,
                panels: ui.panels,
            });
        }
    }
    Ok(found)
}

/// Why the panels could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    /// The daemon answered and will answer the same again: it knows no plugins or refuses.
    Refused,
    /// No usable answer.
    Lost,
}

impl From<ClientError> for Failure {
    fn from(error: ClientError) -> Self {
        match error.problem() {
            Some(problem) if problem.status < 500 => Self::Refused,
            _ => Self::Lost,
        }
    }
}

/// The panels on hand.
#[derive(Default)]
pub(crate) struct Panels {
    views: Vec<(PanelId, View)>,
    last_id: u64,
    current: bool,
    loading: bool,
    retry_at: Option<Instant>,
}

impl Panels {
    /// Forget everything (a new connection).
    pub(crate) fn clear(&mut self) {
        // Ids are never used twice, not even across connections.
        *self = Self {
            last_id: self.last_id,
            ..Self::default()
        };
    }

    /// A plugin started, stopped or changed.
    pub(crate) fn mark_stale(&mut self) {
        self.current = false;
        self.retry_at = None;
    }

    /// Whether the panels should be read now. Marks the reading as started.
    pub(crate) fn due(&mut self) -> bool {
        let wait = self.retry_at.is_some_and(|at| at > Instant::now());
        if self.current || self.loading || wait {
            return false;
        }
        self.loading = true;
        // A change during the reading marks the panels stale again.
        self.current = true;
        true
    }

    /// Take the panels of all plugins. A panel that did not change keeps its values and input.
    pub(crate) fn loaded(&mut self, answer: Result<Vec<Described>, Failure>) {
        self.loading = false;
        let found = match answer {
            Ok(found) => found,
            Err(Failure::Refused) => Vec::new(),
            Err(Failure::Lost) => {
                self.current = false;
                self.retry_at = Some(Instant::now() + RETRY);
                return;
            }
        };
        let mut before = std::mem::take(&mut self.views);
        for plugin in found {
            // The daemon checked the panels; one that this version cannot read is left out.
            let Ok(panels) = parse_panels("panels", &plugin.panels) else {
                continue;
            };
            for panel in panels {
                let same = before
                    .iter()
                    .position(|(_, view)| view.shows(&plugin.id, &plugin.name, &panel));
                self.views.push(if let Some(index) = same {
                    before.swap_remove(index)
                } else {
                    self.last_id += 1;
                    let view = View::new(&plugin.id, &plugin.name, panel);
                    (PanelId(self.last_id), view)
                });
            }
        }
    }

    /// Hand `plugin.<id>.<event>` to the panels of that plugin.
    pub(crate) fn event(&mut self, topic: &str, data: &Value) {
        let Some((plugin, event)) = topic
            .strip_prefix("plugin.")
            .and_then(|rest| rest.split_once('.'))
        else {
            return;
        };
        for (_, view) in &mut self.views {
            if view.plugin() == plugin {
                view.event(event, data);
            }
        }
    }

    /// The panels for a place, in the order of the plugins.
    pub(crate) fn at(&self, place: Placement) -> impl Iterator<Item = (PanelId, &View)> {
        self.views
            .iter()
            .filter(move |(_, view)| view.placement() == place)
            .map(|(id, view)| (*id, view))
    }

    /// Whether a reading ended and nothing changed since.
    #[cfg(test)]
    pub(crate) fn read_once(&self) -> bool {
        self.current && !self.loading
    }

    /// One panel, while its plugin runs.
    pub(crate) fn get_mut(&mut self, id: PanelId) -> Option<&mut View> {
        self.views
            .iter_mut()
            .find(|(known, _)| *known == id)
            .map(|(_, view)| view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn described(id: &str, title: &str) -> Described {
        Described {
            id: id.to_owned(),
            name: id.to_owned(),
            panels: vec![json!({
                "id": "main",
                "title": title,
                "placement": "rigTab",
                "items": [{"type": "text", "text": "Hello"}]
            })],
        }
    }

    fn ids(panels: &Panels) -> Vec<PanelId> {
        panels.at(Placement::RigTab).map(|(id, _)| id).collect()
    }

    #[test]
    fn an_unchanged_panel_stays_and_a_changed_one_is_new() {
        let mut panels = Panels::default();
        assert!(panels.due());
        assert!(!panels.due(), "one reading at a time");
        panels.loaded(Ok(vec![described("one", "A"), described("two", "B")]));
        let first = ids(&panels);
        assert_eq!(first.len(), 2);
        assert!(!panels.due(), "nothing changed");

        panels.mark_stale();
        assert!(panels.due());
        panels.loaded(Ok(vec![described("one", "A"), described("two", "C")]));
        let second = ids(&panels);
        assert_eq!(second[0], first[0]);
        assert_ne!(second[1], first[1]);
        assert!(panels.get_mut(first[1]).is_none());
        assert_eq!(panels.at(Placement::ToolsPage).count(), 0);
    }

    #[test]
    fn a_change_during_a_reading_starts_another_one() {
        let mut panels = Panels::default();
        assert!(panels.due());
        panels.mark_stale();
        panels.loaded(Ok(Vec::new()));
        assert!(panels.due());
    }

    #[test]
    fn a_lost_answer_keeps_the_panels_and_a_refusal_ends_the_asking() {
        let mut panels = Panels::default();
        panels.loaded(Ok(vec![described("one", "A")]));
        panels.loaded(Err(Failure::Lost));
        assert_eq!(ids(&panels).len(), 1);
        assert!(!panels.due(), "waits before it asks again");
        panels.mark_stale();
        assert!(panels.due());
        panels.loaded(Err(Failure::Refused));
        assert_eq!(ids(&panels).len(), 0);
        assert!(!panels.due());
    }
}
