// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! A scripted `IDispatch` driver for tests of the device classes.

// The windows-rs implement macro emits these attributes and pointer casts.
#![allow(clippy::inline_always, clippy::ref_as_ptr)]

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use windows::Win32::Foundation::{E_FAIL, E_INVALIDARG};
use windows::Win32::System::Com::{IDispatch_Impl, ITypeInfo};
use windows::core::implement;

use super::*;

/// One scripted answer of a member.
#[derive(Clone)]
pub(crate) enum Reply {
    Value(ComValue),
    Fail(u32),
}

/// ASCOM `PropertyNotImplemented` / `MethodNotImplemented`.
pub(crate) const NOT_IMPLEMENTED: Reply = Reply::Fail(0x8004_0400);
/// ASCOM `InvalidOperationException`.
pub(crate) const INVALID_OPERATION: Reply = Reply::Fail(0x8004_040B);

pub(crate) fn int(value: i32) -> Reply {
    Reply::Value(ComValue::Int(value))
}

pub(crate) fn boolean(value: bool) -> Reply {
    Reply::Value(ComValue::Bool(value))
}

pub(crate) fn float(value: f64) -> Reply {
    Reply::Value(ComValue::Float(value))
}

pub(crate) fn done() -> Reply {
    Reply::Value(ComValue::Empty)
}

#[derive(Default)]
struct Script {
    members: HashMap<String, VecDeque<Reply>>,
    names: Vec<String>,
    writes: Vec<String>,
}

/// Script and journal of the fake driver. Members without a script do not exist.
#[derive(Clone, Default)]
pub(crate) struct Mock(Arc<Mutex<Script>>);

impl Mock {
    fn script(&self) -> MutexGuard<'_, Script> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Script a member. Replies are used in order and the last one repeats. `Name(1)` scripts
    /// one index of an indexed member.
    pub(crate) fn on(&self, member: &str, replies: impl IntoIterator<Item = Reply>) -> &Self {
        self.script()
            .members
            .insert(member.to_owned(), replies.into_iter().collect());
        self
    }

    /// Property writes (`Name=value`) and method calls (`Name(value,…)`), in order.
    pub(crate) fn writes(&self) -> Vec<String> {
        self.script().writes.clone()
    }

    /// Forget the journal.
    pub(crate) fn clear(&self) {
        self.script().writes.clear();
    }

    /// Put this driver into the apartment in place of an activated one.
    pub(crate) async fn install(&self, device: &ComDevice) {
        let mock = self.clone();
        device
            .0
            .call(move |apartment| {
                apartment.device = Some(Object(mock).into());
                apartment.ids.clear();
                Ok(())
            })
            .await
            .unwrap();
    }
}

fn text(value: &ComValue) -> String {
    match value {
        ComValue::Bool(value) => value.to_string(),
        ComValue::Short(value) => value.to_string(),
        ComValue::Int(value) => value.to_string(),
        ComValue::Float(value) => value.to_string(),
        ComValue::Text(value) => value.clone(),
        other => format!("{other:?}"),
    }
}

#[implement(IDispatch)]
struct Object(Mock);

impl IDispatch_Impl for Object_Impl {
    fn GetTypeInfoCount(&self) -> windows::core::Result<u32> {
        Ok(0)
    }

    fn GetTypeInfo(&self, _i: u32, _lcid: u32) -> windows::core::Result<ITypeInfo> {
        Err(E_NOTIMPL.into())
    }

    fn GetIDsOfNames(
        &self,
        _iid: *const GUID,
        names: *const PCWSTR,
        count: u32,
        _lcid: u32,
        out: *mut i32,
    ) -> windows::core::Result<()> {
        if count != 1 || names.is_null() || out.is_null() {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: The caller supplied one readable COM name and one output slot.
        let name = unsafe { (*names).to_string()? };
        let mut script = self.0.script();
        let prefix = format!("{name}(");
        if !script
            .members
            .keys()
            .any(|key| *key == name || key.starts_with(&prefix))
        {
            return Err(DISP_E_UNKNOWNNAME.into());
        }
        script.names.push(name);
        let id = i32::try_from(script.names.len()).map_err(|_| E_FAIL)?;
        // SAFETY: The validated pointer is the caller's single writable output slot.
        unsafe { out.write(id) };
        Ok(())
    }

    fn Invoke(
        &self,
        member: i32,
        _iid: *const GUID,
        _lcid: u32,
        flags: DISPATCH_FLAGS,
        params: *const DISPPARAMS,
        value: *mut VARIANT,
        exception: *mut EXCEPINFO,
        _arg_error: *mut u32,
    ) -> windows::core::Result<()> {
        // SAFETY: Invoke supplied live parameters.
        let params = unsafe { &*params };
        let args = if params.cArgs == 0 {
            &[][..]
        } else {
            // SAFETY: rgvarg holds cArgs initialized values.
            unsafe { std::slice::from_raw_parts(params.rgvarg, params.cArgs as usize) }
        };
        let args: Vec<String> = args
            .iter()
            .rev()
            .map(|arg| decode(arg, false).map(|arg| text(&arg)))
            .collect::<DeviceResult<_>>()
            .map_err(|_| E_INVALIDARG)?;
        let mut script = self.0.script();
        let name = usize::try_from(member - 1)
            .ok()
            .and_then(|index| script.names.get(index).cloned())
            .ok_or(DISP_E_MEMBERNOTFOUND)?;
        let put = flags == DISPATCH_PROPERTYPUT;
        let joined = args.join(",");
        if put {
            script.writes.push(format!("{name}={joined}"));
        } else if flags == DISPATCH_METHOD {
            script.writes.push(format!("{name}({joined})"));
        }
        let indexed = format!("{name}({})", args.first().map_or("", String::as_str));
        let key = if script.members.contains_key(&indexed) {
            indexed
        } else {
            name
        };
        let replies = script.members.get_mut(&key).ok_or(DISP_E_MEMBERNOTFOUND)?;
        let reply = if replies.len() > 1 && !put {
            replies.pop_front()
        } else {
            replies.front().cloned()
        }
        .ok_or(DISP_E_MEMBERNOTFOUND)?;
        match reply {
            Reply::Fail(code) => {
                // SAFETY: Invoke provides writable EXCEPINFO for this exception.
                if let Some(exception) = unsafe { exception.as_mut() } {
                    exception.scode = code.cast_signed();
                }
                Err(DISP_E_EXCEPTION.into())
            }
            Reply::Value(_) if put => {
                // SAFETY: A put passes exactly one initialized argument.
                let written = decode(unsafe { &*params.rgvarg }, false).map_err(|_| E_FAIL)?;
                *replies = VecDeque::from([Reply::Value(written)]);
                Ok(())
            }
            Reply::Value(reply) => {
                if !value.is_null() {
                    let reply = encode(reply).map_err(|_| E_FAIL)?;
                    // SAFETY: Invoke provides a writable result VARIANT.
                    unsafe { value.write(reply) };
                }
                Ok(())
            }
        }
    }
}
