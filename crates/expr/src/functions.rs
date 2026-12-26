// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2016–2026 Stefan Berg and the N.I.N.A. contributors
// Ported-From: nina@2c3624aad9d5dc55b95f347b63eb38b009d4e2f5 NINA.Sequencer/Logic/SymbolBroker.cs

mod logic;
mod math;
mod text;
mod time;
mod utility;

use crate::{Arguments, Context, EvalError, Value};

/// Metadata for a built-in expression function.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FunctionInfo {
    /// NINA's expression spelling.
    pub name: &'static str,
    /// NINA's provider qualifier.
    pub category: &'static str,
    /// Minimum argument count.
    pub min_args: usize,
    /// Maximum argument count, or no fixed bound for variadic functions.
    pub max_args: Option<usize>,
    /// Whether the original provider marks the function as volatile.
    pub volatile: bool,
}

type Apply = fn(&dyn Context, &mut Arguments<'_>) -> Result<Value, EvalError>;

struct Definition {
    info: FunctionInfo,
    apply: Apply,
}

const fn define(
    name: &'static str,
    category: &'static str,
    min_args: usize,
    max_args: Option<usize>,
    volatile: bool,
    apply: Apply,
) -> Definition {
    Definition {
        info: FunctionInfo {
            name,
            category,
            min_args,
            max_args,
            volatile,
        },
        apply,
    }
}

fn definitions() -> impl Iterator<Item = &'static Definition> {
    [math::ALL, logic::ALL, time::ALL, text::ALL, utility::ALL]
        .into_iter()
        .flatten()
}

/// The built-in function catalogue. Extension providers remain in the evaluation context.
pub fn functions() -> impl Iterator<Item = &'static FunctionInfo> {
    definitions().map(|definition| &definition.info)
}

pub(super) fn invoke(
    name: &str,
    context: &dyn Context,
    args: &mut Arguments<'_>,
) -> Result<Value, EvalError> {
    // For NINA's legacy aliases a unique base name also resolves after stripping a qualifier.
    let definition = definitions()
        .find(|f| f.info.name.eq_ignore_ascii_case(name))
        .or_else(|| {
            let (prefix, base) = name.split_once('.').or_else(|| name.split_once('_'))?;
            if prefix.is_empty() {
                return None;
            }
            definitions().find(|f| f.info.name.eq_ignore_ascii_case(base))
        })
        .ok_or_else(|| EvalError::UnknownFunction(name.to_owned()))?;
    let info = &definition.info;
    let count = args.len();
    if count < info.min_args || info.max_args.is_some_and(|max| count > max) {
        return Err(EvalError::Arity {
            name: name.to_owned(),
            count,
        });
    }
    (definition.apply)(context, args)
}
