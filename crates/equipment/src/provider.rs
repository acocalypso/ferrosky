// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The plug point backends implement to be discovered and opened.

use ferrosky_core::error::{DeviceError, DeviceResult};
use ferrosky_core::kind::DeviceKind;
use futures::future::BoxFuture;

use crate::actor::ActorCtx;
use crate::descriptor::DeviceDescriptor;
use crate::handle::AnyHandle;

/// A device backend (simulator, ASCOM, Alpaca, INDI, vendor SDK).
///
/// `discover` lists the devices a backend offers for a slot; `open` creates the driver and
/// spawns its actor (with `spawn_camera` etc., or a `DeviceThread`-backed driver) and returns
/// the handle, **not yet connected**. `ctx.descriptor` is the descriptor returned by
/// `discover` with `kind` set to the slot being filled.
pub trait DeviceProvider: Send + Sync + 'static {
    /// Backend key, equal to `DeviceDescriptor::backend` of everything it offers.
    fn backend(&self) -> &str;
    /// Enumerate devices for `kind`; kinds the backend does not serve return an empty list.
    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>>;
    /// Canonical physical identity across instances and slots. Simulated devices return None.
    /// This hook uses discovery metadata only, without calling the driver or blocking.
    fn claim_key(&self, _descriptor: &DeviceDescriptor) -> Option<String> {
        None
    }
    /// A device `discover` does not list but this backend still opens under `id`, such as an
    /// alias of a listed device that an older profile saved. A lookup in the backend's latest
    /// discovery results: it never contacts devices or blocks. The descriptor's `kind` is `kind`.
    fn resolve(&self, _kind: DeviceKind, _id: &str) -> Option<DeviceDescriptor> {
        None
    }
    /// Open a disconnected driver's interactive setup dialog, if available.
    fn setup_dialog<'a>(
        &'a self,
        _descriptor: &'a DeviceDescriptor,
    ) -> BoxFuture<'a, DeviceResult<()>> {
        Box::pin(async { Err(DeviceError::not_supported("device setup dialog")) })
    }
    /// Create the driver and its actor for `ctx.descriptor` in slot `ctx.kind`.
    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>>;
}
