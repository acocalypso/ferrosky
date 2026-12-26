// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bounded NINA-compatible expressions for sequencer parameters and conditions.

mod functions;
mod grammar;
mod operators;
mod value;

pub use functions::{FunctionInfo, functions};
pub use value::Value;

use jiff::{Timestamp, tz::TimeZone};
use std::collections::BTreeSet;

/// Maximum expression size in bytes.
pub const MAX_SOURCE_BYTES: usize = 16_384;
const MAX_NODES: usize = 2048;
const MAX_DEPTH: usize = 96;
const MAX_STEPS: usize = 8192;
const MAX_TEXT_BYTES: usize = 262_144;

/// A syntax error with a UTF-8 byte offset into the original expression.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message} at byte {offset}")]
pub struct ParseError {
    /// Byte offset of the token which could not be read or parsed.
    pub offset: usize,
    /// Description of the failed syntax rule.
    pub message: &'static str,
}

/// A parsed expression failed to evaluate with the supplied context.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EvalError {
    /// No value is available under this name.
    #[error("undefined symbol {0}")]
    UnknownSymbol(String),
    /// Neither the host nor the built-in registry implements this function.
    #[error("undefined function {0}")]
    UnknownFunction(String),
    /// The argument count does not match the function signature.
    #[error("{name} does not accept {count} arguments")]
    Arity {
        /// Function name.
        name: String,
        /// Number of supplied arguments.
        count: usize,
    },
    /// An operand or argument cannot be interpreted as the requested type.
    #[error("expected {0}")]
    Type(&'static str),
    /// A numeric, date, or indexing operation exceeded the supported range.
    #[error("{0} is outside the supported range")]
    Range(&'static str),
    /// An integer operation divided by zero.
    #[error("division by zero")]
    DivisionByZero,
    /// Evaluation exceeded the nesting, work or intermediate text limit.
    #[error("expression exceeded its evaluation limits")]
    Limit,
    /// A host function failed.
    #[error("{0}")]
    Function(String),
}

/// Resolves sequence-local symbols and extension functions at evaluation time.
pub trait Context {
    /// Look up the spelling used by the expression, including a provider qualifier if present.
    fn symbol(&self, name: &str) -> Option<Value>;

    /// Invoke a registered extension, returning None when the name is not registered.
    /// Inspect the name before evaluating arguments. Unrecognized calls fall back to built-ins.
    fn function(&self, _name: &str, _args: &mut Arguments<'_>) -> Result<Option<Value>, EvalError> {
        Ok(None)
    }

    /// Current timestamp for expressions such as `Now()`.
    fn now(&self) -> Timestamp {
        Timestamp::now()
    }

    /// Time zone used by calendar and display functions.
    fn time_zone(&self) -> TimeZone {
        TimeZone::UTC
    }

    /// Sample a value greater than or equal to zero and less than one.
    fn random(&self) -> f64 {
        rand::random()
    }
}

impl Context for () {
    fn symbol(&self, _name: &str) -> Option<Value> {
        None
    }
}

/// Reusable compiled expression. Parsing performs no symbol lookup or function evaluation.
#[derive(Clone, Debug)]
pub struct Expression {
    source: String,
    nodes: Vec<Node>,
    root: usize,
    symbols: BTreeSet<String>,
}

impl Expression {
    /// Parse `NCalc` syntax with NINA's qualified symbol and function names.
    pub fn parse(source: &str) -> Result<Self, ParseError> {
        grammar::parse(source)
    }

    /// Original source text, for diagnostics and sequence round-tripping.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Distinct referenced symbols in sorted order. Includes references in lazy branches.
    pub fn symbols(&self) -> impl Iterator<Item = &str> {
        self.symbols.iter().map(String::as_str)
    }

    /// Evaluate with a fresh work budget and the current snapshot of host symbols.
    pub fn evaluate(&self, context: &dyn Context) -> Result<Value, EvalError> {
        let mut steps = MAX_STEPS;
        self.evaluate_node(context, &mut steps, self.root, 0)
    }

    fn evaluate_node(
        &self,
        context: &dyn Context,
        steps: &mut usize,
        node: usize,
        depth: usize,
    ) -> Result<Value, EvalError> {
        if *steps == 0 || depth >= MAX_DEPTH {
            return Err(EvalError::Limit);
        }
        *steps -= 1;
        let depth = depth + 1;
        let mut evaluate = |index| self.evaluate_node(context, steps, index, depth);
        match &self.nodes[node] {
            Node::Literal(value) => Ok(value.clone()),
            Node::Symbol(name) => context
                .symbol(name)
                .ok_or_else(|| EvalError::UnknownSymbol(name.clone()))?
                .bounded(),
            Node::List(items) => items
                .iter()
                .map(|&item| evaluate(item))
                .collect::<Result<Vec<_>, _>>()
                .map(Value::List),
            Node::Unary(operator, operand) => operators::unary(*operator, evaluate(*operand)?),
            Node::Binary(op, left, right) => {
                let left = evaluate(*left)?;
                match op {
                    Binary::And if !left.to_bool()? => Ok(Value::Bool(false)),
                    Binary::Or if left.to_bool()? => Ok(Value::Bool(true)),
                    _ => operators::binary(*op, left, evaluate(*right)?),
                }
            }
            Node::Conditional(condition, yes, no) => {
                let choice = if evaluate(*condition)?.to_bool()? {
                    yes
                } else {
                    no
                };
                evaluate(*choice)
            }
            Node::Call(name, nodes) => {
                let mut args = Arguments {
                    expression: self,
                    context,
                    steps,
                    nodes,
                    depth,
                };
                if let Some(value) = context.function(name, &mut args)? {
                    return value.bounded();
                }
                functions::invoke(name, context, &mut args)?.bounded()
            }
        }
    }
}

/// Arguments to a function call. Values are evaluated only when requested.
pub struct Arguments<'a> {
    expression: &'a Expression,
    context: &'a dyn Context,
    steps: &'a mut usize,
    nodes: &'a [usize],
    depth: usize,
}

impl Arguments<'_> {
    /// Number of unevaluated arguments.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// True for a call without arguments.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Evaluate an argument under the enclosing expression's work budget.
    pub fn evaluate(&mut self, index: usize) -> Result<Value, EvalError> {
        let node = *self
            .nodes
            .get(index)
            .ok_or(EvalError::Range("argument index"))?;
        self.expression
            .evaluate_node(self.context, self.steps, node, self.depth)
    }
}

#[derive(Clone, Debug)]
enum Node {
    Literal(Value),
    Symbol(String),
    List(Vec<usize>),
    Unary(Unary, usize),
    Binary(Binary, usize, usize),
    Conditional(usize, usize, usize),
    Call(String, Vec<usize>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Unary {
    Negate,
    Not,
    Complement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Binary {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Power,
    Equal,
    Different,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    And,
    Or,
    MaskAnd,
    MaskOr,
    MaskXor,
    ShiftLeft,
    ShiftRight,
    In,
    NotIn,
    Like,
    NotLike,
}
