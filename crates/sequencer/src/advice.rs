// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Likely mistakes in a sequence that can run all the same.
//!
//! [`crate::Registry::lint`] finds what cannot run. The advice here only asks the user to look
//! again before a night is lost. It stays silent when there is a common reason for the way a
//! sequence is built, for example a single target that is already centered.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::Node;

/// What looks like a mistake.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AdviceKind {
    /// Lights of a target are taken before the mount moves to it.
    LightsBeforeSlew,
    /// A loop has no condition that ends it.
    EndlessLoop,
    /// The autofocus runs before every light.
    AutofocusEveryLight,
    /// A target on a German equatorial mount has no meridian flip.
    NoMeridianFlip,
    /// The meridian flip has no window, neither its own nor one in the mount settings.
    FlipWithoutWindow,
    /// The dome closes in unsafe conditions without parking the mount first.
    DomeClosesOverMount,
}

/// One piece of advice.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct Advice {
    /// Item it is about.
    pub node: Uuid,
    /// What to look at.
    pub kind: AdviceKind,
}

/// What the equipment and the profile add to the picture.
#[derive(Clone, Copy, Debug, Default)]
pub struct Facts {
    /// A German equatorial mount is connected, and this instance flips it.
    pub flips: bool,
    /// The mount settings hold a window for the flip, or the mount does not need one.
    pub flip_window: bool,
    /// A dome closes in unsafe conditions but does not park the mount before.
    pub dome_closes_over_mount: bool,
}

/// Look for likely mistakes, in the order of the sequence.
#[must_use]
pub fn advise(root: &Node, facts: Facts) -> Vec<Advice> {
    let mut found = Vec::new();
    if facts.dome_closes_over_mount && any(root, &is_light) {
        found.push(Advice {
            node: root.id,
            kind: AdviceKind::DomeClosesOverMount,
        });
    }
    let mut walk = Walk {
        facts,
        several: count_targets(root) > 1,
        moves: any(root, &|node| points(node) || node.kind == "mount.unpark"),
        pointed: false,
        found,
    };
    walk.visit(root, false, false);
    walk.found
}

struct Walk {
    facts: Facts,
    /// More than one target takes lights.
    several: bool,
    /// The sequence moves the mount somewhere.
    moves: bool,
    /// The mount was sent somewhere since the last target ended.
    pointed: bool,
    found: Vec<Advice>,
}

impl Walk {
    fn tell(&mut self, node: &Node, kind: AdviceKind) {
        self.found.push(Advice {
            node: node.id,
            kind,
        });
    }

    /// `flip`: a container around this one has a flip trigger. `ends`: one around it has a
    /// condition that ends it.
    fn visit(&mut self, node: &Node, flip: bool, ends: bool) {
        if !node.enabled {
            return;
        }
        let conditions = || node.conditions.iter().filter(|node| node.enabled);
        let ends = ends || conditions().any(may_end);
        if !ends && conditions().next().is_some() && !node.items.is_empty() {
            self.tell(node, AdviceKind::EndlessLoop);
        }
        let mut flip = flip;
        for trigger in node.triggers.iter().filter(|node| node.enabled) {
            match trigger.kind.as_str() {
                "trigger.meridianFlip" | "trigger.programmableMeridianFlip" => {
                    flip = true;
                    let own = ["earliestMinutesAfterMeridian", "latestMinutesAfterMeridian"]
                        .iter()
                        .all(|name| trigger.params.get(*name).is_some_and(|v| !v.is_null()));
                    if self.facts.flips && !self.facts.flip_window && !own {
                        self.tell(trigger, AdviceKind::FlipWithoutWindow);
                    }
                }
                "trigger.autofocusAfterExposures"
                    if trigger
                        .params
                        .get("count")
                        .and_then(serde_json::Value::as_u64)
                        == Some(1) =>
                {
                    self.tell(trigger, AdviceKind::AutofocusEveryLight);
                }
                _ => {}
            }
        }
        let target = is_target(node);
        if target && self.facts.flips && !flip {
            self.tell(node, AdviceKind::NoMeridianFlip);
        }
        if target
            && (self.several || self.moves)
            && !self.pointed
            && light_first(node) == Some(true)
        {
            self.tell(node, AdviceKind::LightsBeforeSlew);
        }
        self.pointed |= points(node);
        for child in &node.items {
            self.visit(child, flip, ends);
        }
        if target {
            self.pointed = false;
        }
    }
}

/// Whether a condition ends its loop at some time. An expression that is just a number or `true`
/// never changes, and safe conditions may last forever.
fn may_end(condition: &Node) -> bool {
    match condition.kind.as_str() {
        "condition.whileSafe" => false,
        "condition.loopWhile" => {
            let text = condition
                .params
                .get("expression")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim();
            !(text.eq_ignore_ascii_case("true") || text.parse::<f64>().is_ok_and(|n| n != 0.0))
        }
        _ => true,
    }
}

/// Whether the target takes a light before it points the mount; `None` without lights.
fn light_first(node: &Node) -> Option<bool> {
    if !node.enabled {
        return None;
    }
    if is_light(node) {
        return Some(true);
    }
    if points(node) {
        return Some(false);
    }
    node.items.iter().find_map(light_first)
}

fn points(node: &Node) -> bool {
    matches!(
        node.kind.as_str(),
        "mount.slew" | "mount.slewAltAz" | "plateSolve.center" | "plateSolve.centerAndRotate"
    )
}

fn is_light(node: &Node) -> bool {
    matches!(
        node.kind.as_str(),
        "imaging.takeExposure"
            | "imaging.takeManyExposures"
            | "imaging.smartExposure"
            | "imaging.takeSubframeExposure"
    ) && node
        .params
        .get("type")
        .and_then(serde_json::Value::as_str)
        .is_none_or(|kind| kind.eq_ignore_ascii_case("light"))
}

fn is_target(node: &Node) -> bool {
    node.enabled && node.kind == "container.deepSkyObject" && any(node, &is_light)
}

fn count_targets(node: &Node) -> usize {
    if !node.enabled {
        return 0;
    }
    usize::from(is_target(node)) + node.items.iter().map(count_targets).sum::<usize>()
}

/// Whether an enabled item of the tree, triggers excluded, is what `wanted` looks for.
fn any(node: &Node, wanted: &dyn Fn(&Node) -> bool) -> bool {
    node.enabled && (wanted(node) || node.items.iter().any(|child| any(child, wanted)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const GERMAN: Facts = Facts {
        flips: true,
        flip_window: true,
        dome_closes_over_mount: false,
    };

    fn with(kind: &str, items: Vec<Node>) -> Node {
        let mut node = Node::new(kind);
        node.items = items;
        node
    }

    fn target(items: &[&str]) -> Node {
        let items = items.iter().map(|kind| Node::new(*kind)).collect();
        with("container.deepSkyObject", items)
    }

    fn kinds(root: &Node, facts: Facts) -> Vec<AdviceKind> {
        advise(root, facts).iter().map(|item| item.kind).collect()
    }

    #[test]
    fn lights_need_a_slew_unless_the_only_target_may_be_centered_already() {
        let light = "imaging.takeExposure";
        let single = with("container.root", vec![target(&[light])]);
        assert_eq!(kinds(&single, Facts::default()), []);

        let good = target(&["mount.slew", light]);
        let two = with("container.root", vec![good.clone(), target(&[light])]);
        let advice = advise(&two, Facts::default());
        assert_eq!(advice.len(), 1);
        assert_eq!(advice[0].kind, AdviceKind::LightsBeforeSlew);
        assert_eq!(advice[0].node, two.items[1].id);

        let late = with(
            "container.root",
            vec![target(&[light, "plateSolve.center"])],
        );
        assert_eq!(
            kinds(&late, Facts::default()),
            [AdviceKind::LightsBeforeSlew]
        );
        // The start of the sequence points the mount for its first target.
        let start = with(
            "container.root",
            vec![Node::new("mount.slew"), target(&[light])],
        );
        assert_eq!(kinds(&start, Facts::default()), []);
        // Darks and switched off items do not matter.
        let mut dark = target(&[light]);
        dark.items[0].params.insert("type".into(), json!("dark"));
        let mut off = target(&[light]);
        off.enabled = false;
        let root = with("container.root", vec![good, dark, off]);
        assert_eq!(kinds(&root, Facts::default()), []);
    }

    #[test]
    fn a_loop_needs_an_end_of_its_own_or_around_it() {
        let mut inner = target(&["imaging.takeExposure"]);
        inner.conditions = vec![Node::new("condition.whileSafe")];
        let mut root = with("container.root", vec![inner]);
        assert_eq!(kinds(&root, Facts::default()), [AdviceKind::EndlessLoop]);
        root.conditions = vec![Node::new("condition.time")];
        assert_eq!(kinds(&root, Facts::default()), []);
        root.conditions.clear();
        for (text, endless) in [
            ("true", true),
            ("1", true),
            ("0", false),
            ("moon < 5", false),
        ] {
            let mut condition = Node::new("condition.loopWhile");
            condition.params.insert("expression".into(), json!(text));
            root.items[0].conditions = vec![condition];
            assert_eq!(kinds(&root, Facts::default()).len(), usize::from(endless));
        }
    }

    #[test]
    fn autofocus_flip_and_dome_are_looked_at() {
        let mut root = with(
            "container.root",
            vec![target(&["mount.slew", "imaging.takeExposure"])],
        );
        assert_eq!(kinds(&root, GERMAN), [AdviceKind::NoMeridianFlip]);
        root.triggers = vec![Node::new("trigger.meridianFlip")];
        assert_eq!(kinds(&root, GERMAN), []);
        let unset = Facts {
            flip_window: false,
            ..GERMAN
        };
        assert_eq!(kinds(&root, unset), [AdviceKind::FlipWithoutWindow]);
        for name in ["earliestMinutesAfterMeridian", "latestMinutesAfterMeridian"] {
            root.triggers[0].params.insert(name.into(), json!(5));
        }
        assert_eq!(kinds(&root, unset), []);

        let mut focus = Node::new("trigger.autofocusAfterExposures");
        focus.params.insert("count".into(), json!(1));
        root.triggers.push(focus);
        let dome = Facts {
            dome_closes_over_mount: true,
            ..GERMAN
        };
        assert_eq!(
            kinds(&root, dome),
            [
                AdviceKind::DomeClosesOverMount,
                AdviceKind::AutofocusEveryLight
            ]
        );
        root.triggers[1].params.insert("count".into(), json!(20));
        assert_eq!(kinds(&root, GERMAN), []);
    }

    #[test]
    fn built_sequences_and_templates_need_no_advice() {
        for template in crate::build::builtin_templates() {
            assert_eq!(
                kinds(&template.document.root, GERMAN),
                [],
                "{}",
                template.name
            );
        }
    }
}
