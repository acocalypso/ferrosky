// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequence items of plugins (P1, T169), with the kind `plugin.<id>.<kind>`.
//!
//! The catalogue follows the installed plugins, so it is rebuilt when it is read. A document
//! never depends on it: an item of a missing or stopped plugin loads, stays and saves unchanged,
//! and only the start validation refuses it.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use ferrosky_app::CoreHandle;
use ferrosky_app::plugins::{
    Channel, ChannelError, InUseGuard, InstructionUpdate, PluginHost, PluginInfo,
};
use ferrosky_core::CancellationToken;
use ferrosky_plugin_meta::schema;
use ferrosky_proto::ValidationErrorItem;
use ferrosky_proto::plugin::{InstructionProgress, InstructionStatus, PluginRunState};
use ferrosky_sequencer::Node;
use ferrosky_sequencer::registry::{
    Availability, ItemCategory, ItemTraits, ItemType, Registry, Stages, plugin_kind,
};
use ferrosky_sequencer::runtime::Phase;
use parking_lot::Mutex;
use serde_json::{Value, json};
use tokio::time::Instant;
use uuid::Uuid;

use super::host::{AppHost, Handler, TriggerCall};
use super::{Inner, RESOURCE};
use crate::problem::{ApiProblem, ApiResult};

/// Time a plugin has to confirm `cancelInstruction`.
const CANCEL_WAIT: Duration = Duration::from_secs(10);
/// Time a plugin has to answer `evaluateTrigger`. The next item waits for it.
const TRIGGER_TIMEOUT: Duration = Duration::from_secs(2);
/// Shortest time between two published progress notes of an item.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
/// Longest text taken over from a plugin, in characters.
const MAX_TEXT: usize = 500;

/// Handler of every plugin kind.
pub(super) static HANDLER: Handler = Handler {
    execute: Some(|host, node, cancel| Box::pin(execute(host, node, cancel))),
    validate: Some(|host, node, _| validate(host, node)),
    condition: None,
    // Only reached for a trigger that is not in the catalogue, and so has no stages.
    trigger: Some(|host, call| {
        Box::pin(async move {
            Item::find(host.core.plugins(), &call.trigger.kind).map_err(|gap| gap.message)?;
            Err("the trigger is not in the catalogue".into())
        })
    }),
    source_due: Some(|host, call| Box::pin(due(host, call))),
    // The plugin decides; the user's containers are the action.
    staged: Some(|_, _| Box::pin(async { Ok(true) })),
};

/// Why an item of a plugin cannot run now.
struct Gap {
    /// The plugin is not installed.
    missing: bool,
    plugin: String,
    message: String,
}

impl Gap {
    fn missing(plugin: &str) -> Self {
        Self {
            missing: true,
            plugin: plugin.to_owned(),
            message: format!("plugin `{plugin}` is not installed"),
        }
    }

    fn unavailable(plugin: &str, message: String) -> Self {
        Self {
            missing: false,
            plugin: plugin.to_owned(),
            message,
        }
    }
}

/// An item type of an installed plugin.
struct Item {
    plugin: PluginInfo,
    /// The plugin's own name for the item.
    kind: String,
    trigger: bool,
    settings: Value,
}

impl Item {
    fn find(plugins: &PluginHost, kind: &str) -> Result<Self, Gap> {
        let (id, kind) = plugin_kind(kind).ok_or_else(|| Gap::missing(kind))?;
        let plugin = plugins.get(id).ok_or_else(|| Gap::missing(id))?;
        let extensions = &plugin.extensions;
        let instruction = extensions
            .instructions
            .iter()
            .find(|item| item.kind == kind)
            .map(|item| (false, &item.settings));
        let trigger = extensions
            .triggers
            .iter()
            .find(|item| item.kind == kind)
            .map(|item| (true, &item.settings));
        let Some((trigger, settings)) = instruction.or(trigger) else {
            return Err(Gap::unavailable(
                id,
                format!(
                    "{} {} has no sequence item `{kind}`",
                    plugin.name, plugin.version
                ),
            ));
        };
        Ok(Self {
            settings: settings_schema(settings),
            trigger,
            kind: kind.to_owned(),
            plugin,
        })
    }

    /// The channel, if the plugin runs and registered the item.
    fn channel(&self, plugins: &PluginHost) -> Result<Arc<Channel>, Gap> {
        let (id, name) = (&self.plugin.id, &self.plugin.name);
        let channel = plugins
            .channel(id)
            .filter(|_| self.plugin.state.state == PluginRunState::Running)
            .ok_or_else(|| Gap::unavailable(id, format!("plugin {name} is not running")))?;
        let registered = channel
            .registered()
            .ok_or_else(|| Gap::unavailable(id, format!("plugin {name} is still starting")))?;
        let kinds = if self.trigger {
            registered.triggers
        } else {
            registered.instructions
        };
        if kinds.contains(&self.kind) {
            Ok(channel)
        } else {
            Err(Gap::unavailable(
                id,
                format!(
                    "plugin {name} does not provide `{}` at the moment",
                    self.kind
                ),
            ))
        }
    }

    /// What the item needs before a run: a plugin that serves it and is not being replaced.
    fn ready(&self, plugins: &PluginHost) -> Result<(), Gap> {
        self.channel(plugins)?;
        if plugins.is_busy(&self.plugin.id) {
            return Err(Gap::unavailable(
                &self.plugin.id,
                format!("plugin {} is being changed", self.plugin.name),
            ));
        }
        Ok(())
    }

    /// The settings a plugin gets: expressions resolved, defaults filled in, valid.
    fn settings(&self, host: &AppHost, node: &Node) -> Result<Value, String> {
        let params = host.resolve(node.id, &Value::Object(node.params.clone()))?;
        let settings = schema::with_defaults(&self.settings, &params);
        issues(schema::validate(&self.settings, &settings).iter())?;
        Ok(settings)
    }

    fn error(&self, message: impl std::fmt::Display) -> String {
        format!("{}: {message}", self.plugin.name)
    }
}

/// A missing schema means that the item has no settings.
fn settings_schema(declared: &Value) -> Value {
    let mut schema = declared.clone();
    if !schema.is_object() {
        return json!({"type": "object", "properties": {}, "additionalProperties": false});
    }
    schema["type"] = json!("object");
    schema
}

fn issues<'a>(found: impl Iterator<Item = &'a schema::SchemaIssue>) -> Result<(), String> {
    let found: Vec<String> = found
        .take(5)
        .map(|issue| {
            format!(
                "{}: {}",
                issue.pointer.trim_start_matches('/'),
                issue.message
            )
        })
        .collect();
    if found.is_empty() {
        Ok(())
    } else {
        Err(format!("invalid settings: {}", found.join("; ")))
    }
}

fn is_expression(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_object)
        .is_some_and(|object| object.len() == 1 && object.contains_key("expr"))
}

/// The settings schema as the catalogue shows it: like the built-in items, top-level numbers
/// also take an expression, and what has a default is not required.
fn params_schema(settings: &Value) -> Value {
    let mut schema = settings_schema(settings);
    let mut defaults = Vec::new();
    if let Some(properties) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        for (name, property) in properties {
            if property.get("default").is_some() {
                defaults.push(name.clone());
            }
            let number = matches!(
                property.get("type").and_then(Value::as_str),
                Some("number" | "integer")
            );
            if !number || property.get("enum").is_some() || property.get("const").is_some() {
                continue;
            }
            let mut field = json!({"oneOf": [property.clone(), {
                "type": "object",
                "properties": {"expr": {"type": "string", "minLength": 1}},
                "required": ["expr"],
                "additionalProperties": false,
            }]});
            for key in ["title", "description", "default"] {
                if let Some(value) = property.get(key) {
                    field[key] = value.clone();
                }
            }
            *property = field;
        }
    }
    if let Some(required) = schema.get_mut("required").and_then(Value::as_array_mut) {
        required.retain(|name| {
            name.as_str()
                .is_none_or(|name| !defaults.iter().any(|default| default == name))
        });
    }
    schema
}

/// The built-in catalogue and the items of all installed plugins.
pub(super) fn catalogue(core: &CoreHandle) -> Registry {
    let mut registry = Registry::clone(&Registry::builtin());
    let plugins = core.plugins();
    for plugin in plugins.list() {
        let extensions = &plugin.extensions;
        let items = extensions
            .instructions
            .iter()
            .map(|item| {
                (
                    ItemCategory::Instruction,
                    &item.kind,
                    &item.name,
                    &item.settings,
                )
            })
            .chain(extensions.triggers.iter().map(|item| {
                (
                    ItemCategory::Trigger,
                    &item.kind,
                    &item.name,
                    &item.settings,
                )
            }));
        for (category, kind, name, settings) in items {
            let kind = format!("plugin.{}.{kind}", plugin.id);
            let trigger = category == ItemCategory::Trigger;
            let ready = Item::find(plugins, &kind).and_then(|item| item.ready(plugins));
            let item = ItemType {
                category,
                display_name: name.clone(),
                params_schema: params_schema(settings),
                availability: match ready {
                    Ok(()) => Availability::Available,
                    Err(gap) => Availability::Unavailable {
                        reason: gap.message,
                    },
                },
                traits: ItemTraits {
                    stages: if trigger {
                        Stages::Around
                    } else {
                        Stages::None
                    },
                    custom_source: trigger,
                    ..ItemTraits::default()
                },
                group: format!("plugin.{}", plugin.id),
                group_name: plugin.name.clone(),
                expression_params: Vec::new(),
                kind,
            };
            if let Err(error) = registry.register(item) {
                tracing::warn!(%error, "sequence item of a plugin ignored");
            }
        }
    }
    registry
}

/// Refuse a run whose enabled items need a plugin that is missing or does not serve them.
pub(super) fn preflight(core: &CoreHandle, root: &Node) -> ApiResult<()> {
    let plugins = core.plugins();
    let mut gaps = Vec::new();
    let mut errors = Vec::new();
    let mut pending = vec![(root, "/root".to_owned())];
    while let Some((node, pointer)) = pending.pop() {
        if !node.enabled {
            continue;
        }
        if plugin_kind(&node.kind).is_some()
            && let Err(gap) = Item::find(plugins, &node.kind).and_then(|item| item.ready(plugins))
        {
            errors.push(ValidationErrorItem {
                pointer: pointer.clone(),
                message: format!("{} ({}): {}", node.kind, node.id, gap.message),
            });
            gaps.push(gap);
        }
        for (list, children) in [
            ("triggers", &node.triggers),
            ("conditions", &node.conditions),
            ("items", &node.items),
        ] {
            let children = children.iter().enumerate().rev();
            pending.extend(
                children.map(|(index, child)| (child, format!("{pointer}/{list}/{index}"))),
            );
        }
    }
    // A plugin to install comes before one to start.
    let Some(gap) = gaps.iter().find(|gap| gap.missing).or(gaps.first()) else {
        return Ok(());
    };
    let problem = ApiProblem::validation(errors);
    let plugin = [("plugin", gap.plugin.clone())];
    Err(if gap.missing {
        problem.with_reason("sequence-plugin-missing", &plugin)
    } else {
        problem.with_reason("sequence-plugin-unavailable", &plugin)
    })
}

fn validate(host: &AppHost, node: &Node) -> Result<(), String> {
    let plugins = host.core.plugins();
    let item = Item::find(plugins, &node.kind).map_err(|gap| gap.message)?;
    item.ready(plugins).map_err(|gap| gap.message)?;
    let settings = schema::with_defaults(&item.settings, &Value::Object(node.params.clone()));
    // An expression has its value at run time only.
    issues(
        schema::validate(&item.settings, &settings)
            .iter()
            .filter(|issue| !is_expression(settings.pointer(&issue.pointer))),
    )
}

/// The `context` of a call: ids, the enclosing deep-sky target and the filter in use.
fn context(host: &AppHost, id: Uuid) -> Value {
    let scope = host
        .plugins
        .sequence
        .get()
        .and_then(Weak::upgrade)
        .and_then(|sequence| sequence.runner.scope(id));
    let (container, target) = scope.map_or((None, None), |scope| (scope.container, scope.target));
    let filter = crate::map::devices::filter_wheel_state(&host.core)
        .status
        .filter(|status| status.slot.is_some())
        .map(|status| {
            json!({"id": status.filter_id, "name": status.filter_name, "slot": status.slot})
        });
    json!({
        "runId": host.core.jobs().holder(&RESOURCE),
        "containerId": container,
        "itemId": id,
        "target": target.map(|target| {
            json!({"name": target.get("name"), "coordinates": target.get("target")})
        }),
        "filter": filter,
    })
}

/// Text of a plugin for a status line.
fn text(message: &str) -> String {
    message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_TEXT)
        .collect::<String>()
        .trim()
        .to_owned()
}

fn progress_note(progress: &InstructionProgress) -> Option<String> {
    let percent = progress
        .fraction
        .map(|fraction| format!("{:.0} %", fraction.clamp(0.0, 1.0) * 100.0));
    let message = progress.message.as_deref().map(text);
    let parts: Vec<String> = percent
        .into_iter()
        .chain(message.filter(|message| !message.is_empty()))
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

async fn execute(host: &AppHost, node: &Node, cancel: &CancellationToken) -> Result<(), String> {
    let plugins = host.core.plugins();
    let item = Item::find(plugins, &node.kind).map_err(|gap| gap.message)?;
    let channel = item.channel(plugins).map_err(|gap| gap.message)?;
    let settings = item.settings(host, node)?;
    let started = channel.run_instruction(item.kind.clone(), settings, context(host, node.id));
    let mut run = tokio::select! {
        () = cancel.cancelled() => return Ok(()),
        run = started => run.map_err(|error| item.error(error))?,
    };
    let mut cancel_deadline: Option<Instant> = None;
    let mut note = None;
    let mut next_note = Instant::now();
    loop {
        let update = tokio::select! {
            biased;
            () = cancel.cancelled(), if cancel_deadline.is_none() => {
                run.cancel();
                cancel_deadline = Some(Instant::now() + CANCEL_WAIT);
                continue;
            }
            () = tokio::time::sleep_until(cancel_deadline.unwrap_or(next_note)),
                if cancel_deadline.is_some() =>
            {
                let message = item.error(format_args!(
                    "no answer to the cancellation within {} s",
                    CANCEL_WAIT.as_secs()
                ));
                host.plugins.unanswered.lock().insert(node.id, message.clone());
                return Err(message);
            }
            () = tokio::time::sleep_until(next_note), if note.is_some() => {
                host.plugins.set_note(node.id, note.take());
                next_note = Instant::now() + PROGRESS_INTERVAL;
                continue;
            }
            update = run.next() => update,
        };
        match update {
            Some(InstructionUpdate::Progress(progress)) => {
                note = progress_note(&progress).or(note);
            }
            Some(InstructionUpdate::Result(result)) => {
                let message = result.message.as_deref().map(text);
                return match result.status {
                    InstructionStatus::Succeeded => Ok(()),
                    InstructionStatus::Cancelled if cancel_deadline.is_some() => Ok(()),
                    InstructionStatus::Cancelled => {
                        Err(item.error(message.unwrap_or_else(|| "cancelled by the plugin".into())))
                    }
                    InstructionStatus::Failed => {
                        Err(item.error(message.unwrap_or_else(|| "the instruction failed".into())))
                    }
                };
            }
            None => return Err(item.error("the plugin stopped while the instruction was running")),
        }
    }
}

/// Ask the plugin whether its trigger fires before an item. An error is recorded on the trigger,
/// which does not fire, and the item runs.
async fn due(host: &AppHost, call: TriggerCall<'_>) -> Result<bool, String> {
    if call.phase != Phase::Before {
        return Ok(false);
    }
    let plugins = host.core.plugins();
    let item = Item::find(plugins, &call.trigger.kind).map_err(|gap| gap.message)?;
    let channel = item.channel(plugins).map_err(|gap| gap.message)?;
    let settings = item.settings(host, call.trigger)?;
    // The ids name the item that is about to run; the trigger has its own.
    let mut context = context(host, call.item.id);
    context["triggerId"] = json!(call.trigger.id);
    context["phase"] = json!("before");
    context["itemKind"] = json!(call.item.kind);
    let answer = tokio::select! {
        () = call.cancel.cancelled() => return Ok(false),
        answer = channel.evaluate_trigger(item.kind.clone(), settings, context, TRIGGER_TIMEOUT) => answer,
    };
    match answer {
        Ok(answer) if answer.fire => Ok(true),
        Ok(answer) => match answer.message {
            Some(message) => Err(item.error(text(&message))),
            None => Ok(false),
        },
        Err(ChannelError::Timeout) => Err(item.error(format_args!(
            "the trigger did not answer within {} s and was skipped",
            TRIGGER_TIMEOUT.as_secs()
        ))),
        Err(error) => Err(item.error(error)),
    }
}

/// Plugins in use by a run, by id.
type Guards = HashMap<String, InUseGuard>;

/// State of plugin items in the sequencer.
#[derive(Default)]
pub(super) struct Session {
    sequence: OnceLock<Weak<Inner>>,
    /// Items whose plugin did not confirm the cancellation.
    unanswered: Mutex<HashMap<Uuid, String>>,
    /// The plugins of the current run and the number of the run they belong to.
    in_use: Mutex<(u64, Option<Guards>)>,
}

impl Session {
    pub(super) fn attach(&self, sequence: &Arc<Inner>) {
        let _ = self.sequence.set(Arc::downgrade(sequence));
    }

    pub(super) fn take_unanswered(&self, id: Uuid) -> Option<String> {
        self.unanswered.lock().remove(&id)
    }

    /// Also mark the plugins of a changed or generated part of the running sequence.
    pub(super) fn add(&self, core: &CoreHandle, root: &Node) {
        if let Some(guards) = &mut self.in_use.lock().1 {
            mark(core.plugins(), root, guards);
        }
    }

    fn set_note(&self, id: Uuid, note: Option<String>) {
        if let Some(sequence) = self.sequence.get().and_then(Weak::upgrade) {
            sequence.runner.set_detail(id, note);
        }
    }
}

fn mark(plugins: &PluginHost, root: &Node, guards: &mut Guards) {
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        if let Some((id, _)) = plugin_kind(&node.kind)
            && !guards.contains_key(id)
            && plugins.get(id).is_some()
        {
            guards.insert(id.to_owned(), plugins.mark_in_use(id));
        }
        pending.extend(
            node.items
                .iter()
                .chain(&node.conditions)
                .chain(&node.triggers),
        );
    }
}

/// Keeps the plugins of a sequence marked as in use until the run ends, however it ends.
pub(super) struct Hold {
    host: Arc<AppHost>,
    run: u64,
}

impl Hold {
    pub(super) fn new(host: &Arc<AppHost>, root: &Node) -> Self {
        let mut guards = Guards::new();
        mark(host.core.plugins(), root, &mut guards);
        host.plugins.unanswered.lock().clear();
        let mut in_use = host.plugins.in_use.lock();
        in_use.0 += 1;
        in_use.1 = Some(guards);
        Self {
            host: Arc::clone(host),
            run: in_use.0,
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut in_use = self.host.plugins.in_use.lock();
        // The next run may have started already.
        if in_use.0 == self.run {
            in_use.1 = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_take_expressions_and_defaults_are_optional() {
        let schema = params_schema(&json!({
            "properties": {
                "gain": {"type": "integer", "title": "Gain", "default": 3},
                "mode": {"type": "integer", "enum": [1, 2]},
                "name": {"type": "string"}
            },
            "required": ["gain", "name"]
        }));
        assert_eq!(schema["required"], json!(["name"]));
        assert_eq!(schema["properties"]["gain"]["title"], "Gain");
        assert_eq!(schema["properties"]["gain"]["oneOf"][0]["type"], "integer");
        assert_eq!(schema["properties"]["mode"]["type"], "integer");
        let empty = params_schema(&Value::Null);
        assert_eq!(empty["additionalProperties"], false);
    }

    #[test]
    fn progress_notes_are_short_single_lines() {
        let progress = |fraction, message: &str| InstructionProgress {
            id: 1,
            fraction,
            message: Some(message.into()),
        };
        assert_eq!(
            progress_note(&progress(Some(0.42), "frame\n3")).unwrap(),
            "42 % frame 3"
        );
        assert_eq!(progress_note(&progress(Some(7.0), "")).unwrap(), "100 %");
        assert_eq!(progress_note(&progress(None, " ")), None);
        assert_eq!(
            progress_note(&progress(None, &"x".repeat(9000)))
                .unwrap()
                .len(),
            MAX_TEXT
        );
    }
}
