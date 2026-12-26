// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sequence-local expression bindings and mutable values.

use std::{
    cell::Cell,
    collections::{BTreeMap, HashMap},
};

use ferrosky_expr::{Arguments, Context, EvalError, Expression, Value};
use ferrosky_sequencer::Node;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

const MAX_CONSTANT_LOOKUPS: usize = 64;
const MAX_CONSTANT_DEPTH: u8 = 16;

/// Run-scoped mutable state and lexical symbol index.
#[derive(Default)]
pub(super) struct Variables {
    state: Mutex<State>,
    /// Values that the next run starts with.
    restored: Mutex<Option<BTreeMap<Uuid, SavedValue>>>,
}

/// A variable's value in the stored progress of a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "camelCase")]
pub(super) enum SavedValue {
    Null,
    Bool(bool),
    Int(i32),
    Long(i64),
    Unsigned(u64),
    Float(f64),
    Text(String),
    DateTime(jiff::civil::DateTime),
    Duration(i64),
    List(Vec<SavedValue>),
}

impl SavedValue {
    /// `None` for a number that JSON cannot hold.
    fn new(value: &Value) -> Option<Self> {
        Some(match value {
            Value::Null => Self::Null,
            Value::Bool(value) => Self::Bool(*value),
            Value::Int(value) => Self::Int(*value),
            Value::Long(value) => Self::Long(*value),
            Value::Unsigned(value) => Self::Unsigned(*value),
            Value::Float(value) => Self::Float(Some(*value).filter(|value| value.is_finite())?),
            Value::Text(value) => Self::Text(value.clone()),
            Value::DateTime(value) => Self::DateTime(*value),
            Value::Duration(value) => Self::Duration(*value),
            Value::List(values) => Self::List(values.iter().map(Self::new).collect::<Option<_>>()?),
        })
    }
}

impl From<SavedValue> for Value {
    fn from(saved: SavedValue) -> Self {
        match saved {
            SavedValue::Null => Self::Null,
            SavedValue::Bool(value) => Self::Bool(value),
            SavedValue::Int(value) => Self::Int(value),
            SavedValue::Long(value) => Self::Long(value),
            SavedValue::Unsigned(value) => Self::Unsigned(value),
            SavedValue::Float(value) => Self::Float(value),
            SavedValue::Text(value) => Self::Text(value),
            SavedValue::DateTime(value) => Self::DateTime(value),
            SavedValue::Duration(value) => Self::Duration(value),
            SavedValue::List(values) => Self::List(values.into_iter().map(Self::from).collect()),
        }
    }
}

#[derive(Default)]
struct State {
    parents: HashMap<Uuid, Option<Uuid>>,
    local: HashMap<Uuid, HashMap<String, Uuid>>,
    global: HashMap<String, Uuid>,
    bindings: HashMap<Uuid, Binding>,
}

enum Binding {
    Constant(Expression),
    Mutable(Option<Value>),
}

enum Instruction<'a> {
    Constant(&'a str, Expression, bool),
    Variable(&'a str, Expression, bool),
    Set(&'a str, Expression),
    SetDate(&'a str, [i8; 3]),
}

/// Whether the instruction belongs to the implemented variable surface.
pub(super) fn supports(kind: &str) -> bool {
    matches!(
        kind,
        "variable.constant"
            | "variable.globalConstant"
            | "variable.variable"
            | "variable.globalVariable"
            | "variable.resetVariable"
            | "variable.resetVariableToDate"
    )
}

/// Validate the instruction's inputs without evaluating runtime symbols.
pub(super) fn validate(node: &Node) -> Result<(), String> {
    parse(node).map(|_| ())
}

impl Variables {
    /// Rebuild the declaration index and clear any values from an earlier run.
    pub(super) fn prepare(&self, root: &Node) -> Result<(), String> {
        let mut state = State::default();
        state.index(root, None)?;
        *self.state.lock() = state;
        Ok(())
    }

    /// Values of all variables that have one.
    pub(super) fn save(&self) -> BTreeMap<Uuid, SavedValue> {
        let state = self.state.lock();
        let values = state
            .bindings
            .iter()
            .filter_map(|(id, binding)| match binding {
                Binding::Mutable(Some(value)) => Some((*id, SavedValue::new(value)?)),
                _ => None,
            });
        values.collect()
    }

    /// Let the next run start with these values instead of empty variables.
    pub(super) fn restore_next(&self, values: BTreeMap<Uuid, SavedValue>) {
        *self.restored.lock() = Some(values);
    }

    /// Take over the values of [`Self::restore_next`] once the run has prepared its variables.
    pub(super) fn apply_restored(&self) {
        let values = self.restored.lock().take().unwrap_or_default();
        let mut state = self.state.lock();
        for (id, value) in values {
            if let Some(Binding::Mutable(slot)) = state.bindings.get_mut(&id) {
                *slot = Some(value.into());
            }
        }
    }

    /// Evaluate an expression in the instruction's lexical scope.
    pub(super) fn evaluate(
        &self,
        node: Uuid,
        source: &str,
        base: &dyn Context,
    ) -> Result<Value, String> {
        let expr = Expression::parse(source).map_err(|error| error.to_string())?;
        self.evaluate_compiled(node, &expr, base)
    }

    /// Evaluate an already parsed expression against the current scoped values.
    pub(super) fn evaluate_compiled(
        &self,
        node: Uuid,
        expr: &Expression,
        base: &dyn Context,
    ) -> Result<Value, String> {
        self.state.lock().evaluate(node, expr, base)
    }

    /// Execute a declaration or assignment as a single transaction.
    pub(super) fn execute(&self, node: &Node, base: &dyn Context) -> Result<(), String> {
        match parse(node)? {
            Instruction::Constant(..) => Ok(()),
            Instruction::Variable(name, expr, _) => {
                let mut state = self.state.lock();
                let value = state.evaluate(node.id, &expr, base)?;
                state.update(node.id, name, value, false)
            }
            Instruction::Set(name, expr) => {
                let mut state = self.state.lock();
                let id = state.assignment(node.id, name)?;
                let value = state.evaluate(node.id, &expr, base)?;
                state.update(id, name, value, true)
            }
            Instruction::SetDate(name, [hour, minute, second]) => {
                let mut state = self.state.lock();
                let id = state.assignment(node.id, name)?;
                let tz = base.time_zone();
                let local = base.now().to_zoned_datetime(tz.clone());
                let date = local
                    .date()
                    .at(hour, minute, second, 0)
                    .to_zoned_datetime(tz)
                    .map_err(|error| error.to_string())?;
                state.update(id, name, Value::Long(date.timestamp().as_second()), true)
            }
        }
    }
}

impl State {
    fn index(&mut self, node: &Node, parent: Option<Uuid>) -> Result<(), String> {
        self.parents.insert(node.id, parent);
        if !node.enabled {
            return Ok(());
        }
        if supports(&node.kind)
            && let Ok(instruction) = parse(node)
        {
            match instruction {
                Instruction::Constant(name, expr, global) => {
                    self.register(node.id, parent, name, global, Binding::Constant(expr))?;
                }
                Instruction::Variable(name, _, global) => {
                    self.register(node.id, parent, name, global, Binding::Mutable(None))?;
                }
                Instruction::Set(..) | Instruction::SetDate(..) => {}
            }
        }
        for child in node
            .items
            .iter()
            .chain(&node.conditions)
            .chain(&node.triggers)
        {
            self.index(child, Some(node.id))?;
        }
        Ok(())
    }

    fn register(
        &mut self,
        id: Uuid,
        parent: Option<Uuid>,
        name: &str,
        global: bool,
        value: Binding,
    ) -> Result<(), String> {
        let names = match (global, parent) {
            (false, Some(scope)) => self.local.entry(scope).or_default(),
            _ => &mut self.global,
        };
        if names.insert(name.to_owned(), id).is_some() {
            return Err(format!(
                "duplicate variable or constant {name} in the same scope"
            ));
        }
        self.bindings.insert(id, value);
        Ok(())
    }

    fn lookup(&self, node: Uuid, name: &str) -> Option<Uuid> {
        let mut scope = Some(node);
        while let Some(id) = scope {
            if let Some(binding) = self.local.get(&id).and_then(|names| names.get(name)) {
                return Some(*binding);
            }
            scope = self.parents.get(&id).copied().flatten();
        }
        self.global.get(name).copied()
    }

    fn assignment(&self, node: Uuid, name: &str) -> Result<Uuid, String> {
        self.lookup(node, name)
            .ok_or_else(|| format!("no variable {name} is in scope"))
    }

    fn update(
        &mut self,
        id: Uuid,
        name: &str,
        value: Value,
        must_exist: bool,
    ) -> Result<(), String> {
        match self.bindings.get_mut(&id) {
            Some(Binding::Mutable(slot)) if !must_exist || slot.is_some() => {
                *slot = Some(value);
                Ok(())
            }
            Some(Binding::Mutable(_)) => Err(format!("variable {name} has not been initialized")),
            Some(Binding::Constant(_)) => Err(format!("constant {name} cannot be assigned")),
            None => Err(format!("no variable {name} is in scope")),
        }
    }

    fn evaluate(&self, node: Uuid, expr: &Expression, base: &dyn Context) -> Result<Value, String> {
        let context = Scoped {
            state: self,
            node,
            base,
            remaining: &Cell::new(MAX_CONSTANT_LOOKUPS),
            constant_depth: 0,
        };
        expr.evaluate(&context).map_err(|error| error.to_string())
    }
}

#[derive(Clone, Copy)]
struct Scoped<'a> {
    state: &'a State,
    node: Uuid,
    base: &'a dyn Context,
    remaining: &'a Cell<usize>,
    constant_depth: u8,
}

impl Context for Scoped<'_> {
    fn symbol(&self, name: &str) -> Option<Value> {
        let Some(id) = self.state.lookup(self.node, name) else {
            return self.base.symbol(name);
        };
        match self.state.bindings.get(&id)? {
            Binding::Mutable(value) if self.constant_depth == 0 => value.clone(),
            Binding::Mutable(_) => None,
            Binding::Constant(expr) => {
                if self.constant_depth >= MAX_CONSTANT_DEPTH {
                    return None;
                }
                self.remaining.set(self.remaining.get().checked_sub(1)?);
                expr.evaluate(&Self {
                    node: id,
                    constant_depth: self.constant_depth + 1,
                    ..*self
                })
                .ok()
            }
        }
    }

    fn function(&self, name: &str, args: &mut Arguments<'_>) -> Result<Option<Value>, EvalError> {
        self.base.function(name, args)
    }

    fn now(&self) -> jiff::Timestamp {
        self.base.now()
    }

    fn time_zone(&self) -> jiff::tz::TimeZone {
        self.base.time_zone()
    }

    fn random(&self) -> f64 {
        self.base.random()
    }
}

fn parse(node: &Node) -> Result<Instruction<'_>, String> {
    let name = node
        .params
        .get("name")
        .and_then(serde_json::Value::as_str)
        .filter(|name| valid_name(name))
        .ok_or("expected an ASCII variable identifier")?;
    let expression = || {
        let source = node
            .params
            .get("expression")
            .and_then(serde_json::Value::as_str)
            .ok_or("a variable expression is required")?;
        Expression::parse(source).map_err(|error| error.to_string())
    };
    match node.kind.as_str() {
        "variable.constant" | "variable.globalConstant" => Ok(Instruction::Constant(
            name,
            expression()?,
            node.kind == "variable.globalConstant",
        )),
        "variable.variable" | "variable.globalVariable" => Ok(Instruction::Variable(
            name,
            expression()?,
            node.kind == "variable.globalVariable",
        )),
        "variable.resetVariable" => Ok(Instruction::Set(name, expression()?)),
        "variable.resetVariableToDate" => {
            if node
                .params
                .get("provider")
                .and_then(serde_json::Value::as_str)
                != Some("localTime")
            {
                return Err("date assignment requires the localTime provider".to_owned());
            }
            let field = |key: &str, max: i8| {
                node.params
                    .get(key)
                    .and_then(serde_json::Value::as_i64)
                    .and_then(|value| i8::try_from(value).ok())
                    .filter(|value| (0..=max).contains(value))
                    .ok_or_else(|| format!("{key} must be a whole number between 0 and {max}"))
            };
            Ok(Instruction::SetDate(
                name,
                [
                    field("hours", 23)?,
                    field("minutes", 59)?,
                    field("seconds", 59)?,
                ],
            ))
        }
        _ => Err(format!("{} is not a variable instruction", node.kind)),
    }
}

fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn action(kind: &str, name: &str, expression: &str) -> Node {
        let mut node = Node::new(format!("variable.{kind}"));
        node.params = json!({"name": name, "expression": expression})
            .as_object()
            .unwrap()
            .clone();
        node
    }

    #[test]
    fn constants_are_forward_visible_and_variables_are_scoped_and_reset_per_run() {
        let mut root = Node::new("container.sequential");
        root.items.push(action("globalVariable", "value", "2"));
        let mut local = Node::new("container.sequential");
        local.items = vec![
            action("variable", "value", "configured + 1"),
            action("resetVariable", "value", "value + 1"),
            action("constant", "configured", "7"),
            action("resetVariable", "configured", "42"),
        ];
        let sibling = Node::new("container.sequential");
        root.items.extend([local, sibling]);

        let vars = Variables::default();
        vars.prepare(&root).unwrap();
        let (global, local, sibling) = (&root.items[0], &root.items[1], &root.items[2]);
        let evaluate = |id, source| vars.evaluate(id, source, &());
        vars.execute(global, &()).unwrap();
        assert_eq!(evaluate(local.id, "configured").unwrap(), Value::Int(7));
        assert!(evaluate(local.id, "value").is_err());
        assert!(evaluate(sibling.id, "configured").is_err());
        assert!(vars.execute(&local.items[1], &()).is_err());
        vars.execute(&local.items[0], &()).unwrap();
        vars.execute(&local.items[1], &()).unwrap();
        assert_eq!(evaluate(local.id, "value").unwrap(), Value::Int(9));
        assert_eq!(evaluate(sibling.id, "value").unwrap(), Value::Int(2));
        assert!(
            vars.execute(&local.items[3], &())
                .unwrap_err()
                .contains("cannot be assigned")
        );
        vars.prepare(&root).unwrap();
        assert!(evaluate(sibling.id, "value").is_err());
    }

    #[test]
    fn duplicate_declarations_and_cyclic_constants_report_errors() {
        let mut root = Node::new("container.sequential");
        root.items = vec![action("constant", "a", "b"), action("constant", "b", "a")];
        let vars = Variables::default();
        vars.prepare(&root).unwrap();
        assert!(vars.evaluate(root.id, "a", &()).is_err());
        root.items.push(action("variable", "a", "1"));
        assert!(vars.prepare(&root).unwrap_err().contains("duplicate"));
    }

    #[test]
    fn manual_date_assignment_uses_the_hosts_local_date_and_zone() {
        struct Clock;

        impl Context for Clock {
            fn symbol(&self, _: &str) -> Option<Value> {
                None
            }

            fn now(&self) -> jiff::Timestamp {
                "2026-03-16T00:15:00Z".parse().unwrap()
            }

            fn time_zone(&self) -> jiff::tz::TimeZone {
                jiff::tz::TimeZone::fixed(jiff::tz::offset(-7))
            }
        }

        let mut root = Node::new("container.sequential");
        let mut reset = Node::new("variable.resetVariableToDate");
        reset.params = json!({
            "name": "deadline", "provider": "localTime",
            "hours": 23, "minutes": 30, "seconds": 0
        })
        .as_object()
        .unwrap()
        .clone();
        root.items = vec![action("variable", "deadline", "0"), reset];
        let vars = Variables::default();
        vars.prepare(&root).unwrap();
        vars.execute(&root.items[0], &Clock).unwrap();
        vars.execute(&root.items[1], &Clock).unwrap();
        let expected = "2026-03-16T06:30:00Z"
            .parse::<jiff::Timestamp>()
            .unwrap()
            .as_second();
        assert_eq!(
            vars.evaluate(root.id, "deadline", &Clock).unwrap(),
            Value::Long(expected)
        );
    }
}
