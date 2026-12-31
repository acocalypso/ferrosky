// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Machinery shared by all actors: context, common driver operations, the actor loop and
//! the interruptible wait used by long operations.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use ferrosky_core::CancellationToken;
use ferrosky_core::bus::Emitter;
use ferrosky_core::clock::{Clock, SystemClock};
use ferrosky_core::coords::Equatorial;
use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind, ErrorReason};
use ferrosky_core::frame::FramePool;
use ferrosky_core::kind::DeviceKind;
use futures::FutureExt;
use tokio::sync::{mpsc, oneshot, watch};

use crate::claims::DeviceClaim;
use crate::descriptor::{DeviceDescriptor, DisconnectReason};
use crate::event::EquipmentEvent;
use crate::explain;
use crate::handle::DeviceLink;
use crate::properties::DeviceProperty;
use crate::remote::DriverSlot;
use crate::state::DeviceState;

/// Converts coordinates to J2000 given the current time.
pub type J2000Fn = Arc<dyn Fn(Equatorial, jiff::Timestamp) -> Equatorial + Send + Sync>;

/// Everything an actor needs from its environment.
#[derive(Clone)]
pub struct ActorCtx {
    /// Slot this actor serves (`GuideCamera` for the second camera).
    pub kind: DeviceKind,
    /// Identity of the device.
    pub descriptor: DeviceDescriptor,
    /// Event sink.
    pub emitter: Emitter<EquipmentEvent>,
    /// Time source.
    pub clock: Arc<dyn Clock>,
    /// Pool camera drivers allocate frames from.
    pub frame_pool: FramePool,
    /// Status poll interval while idle.
    pub poll_interval: Duration,
    /// Cancelled when the daemon shuts down; the actor disconnects with `Shutdown`.
    pub shutdown: CancellationToken,
    /// Coordinate conversion used for `MountStatus::coordinates_j2000`.
    pub to_j2000: J2000Fn,
    /// Held until the actor has finished and its driver has been dropped.
    pub(crate) claim: Option<DeviceClaim>,
    /// Takes the driver instead of an actor, see [`ActorCtx::keep_driver`].
    pub(crate) driver_slot: Option<DriverSlot>,
}

impl ActorCtx {
    /// Context with a no-op emitter, the system clock, a 1 s poll interval and a 4-frame pool.
    #[must_use]
    pub fn new(kind: DeviceKind, descriptor: DeviceDescriptor) -> Self {
        Self {
            kind,
            descriptor,
            emitter: Emitter::noop(),
            clock: Arc::new(SystemClock),
            frame_pool: FramePool::new(4),
            poll_interval: Duration::from_secs(1),
            shutdown: CancellationToken::new(),
            to_j2000: Arc::new(super::default_to_j2000_fn),
            claim: None,
            driver_slot: None,
        }
    }

    /// Make a provider that opens this context leave its driver in the returned slot instead of
    /// giving it to an actor. The handle it returns is dead. For a process that runs drivers for
    /// the daemon.
    #[must_use]
    pub fn keep_driver(&mut self) -> DriverSlot {
        self.driver_slot.insert(DriverSlot::default()).clone()
    }

    /// Interval used while a long operation is running (at most 250 ms).
    #[must_use]
    pub fn busy_interval(&self) -> Duration {
        self.poll_interval.min(Duration::from_millis(250))
    }
}

/// Reply channel of a command.
pub type Reply<T> = oneshot::Sender<DeviceResult<T>>;

pub(crate) fn gone() -> DeviceError {
    DeviceError::new(ErrorKind::Disconnected, "device actor stopped")
}

/// Common driver surface, implemented for every driver trait through [`Wrap`].
pub trait CommonDriver: Send + 'static {
    /// Capabilities type.
    type Caps: Clone + Send + Sync + 'static;
    /// Status type.
    type Status: Clone + PartialEq + Send + Sync + 'static;
    /// Discard readings on a failed poll instead of retaining stale observations.
    const INVALIDATE_STATUS_ON_ERROR: bool = false;
    /// Open.
    fn c_connect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Close.
    fn c_disconnect(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
    /// Capabilities.
    fn c_capabilities(&mut self) -> impl Future<Output = DeviceResult<Self::Caps>> + Send;
    /// Status.
    fn c_status(&mut self) -> impl Future<Output = DeviceResult<Self::Status>> + Send;
    /// Properties.
    fn c_properties(&mut self) -> impl Future<Output = DeviceResult<Vec<DeviceProperty>>> + Send;
    /// Set properties.
    fn c_set_properties(
        &mut self,
        values: serde_json::Map<String, serde_json::Value>,
    ) -> impl Future<Output = DeviceResult<()>> + Send;
}

/// Commands every device understands.
pub enum CommonCmd {
    /// Connect the driver.
    Connect {
        /// Cancellation.
        ct: CancellationToken,
        /// Reply.
        reply: Reply<()>,
    },
    /// Disconnect the driver.
    Disconnect {
        /// Reason reported in the event.
        reason: DisconnectReason,
        /// Reply.
        reply: Reply<()>,
    },
    /// Read properties.
    Properties {
        /// Reply.
        reply: Reply<Vec<DeviceProperty>>,
    },
    /// Write properties.
    SetProperties {
        /// New values.
        values: serde_json::Map<String, serde_json::Value>,
        /// Reply.
        reply: Reply<()>,
    },
}

impl CommonCmd {
    fn busy() -> DeviceError {
        DeviceError::busy("device is busy with another operation")
    }

    /// Answer with `Busy`.
    pub fn reject_busy(self) {
        match self {
            Self::Connect { reply, .. }
            | Self::Disconnect { reply, .. }
            | Self::SetProperties { reply, .. } => {
                let _ = reply.send(Err(Self::busy()));
            }
            Self::Properties { reply } => {
                let _ = reply.send(Err(Self::busy()));
            }
        }
    }

    /// `Disconnect` interrupts a running operation; everything else does not.
    pub fn into_interrupt(self) -> Result<Interrupt, Self> {
        match self {
            Self::Disconnect { reason, reply } => Ok(Interrupt::Disconnect(reason, reply)),
            other => Err(other),
        }
    }
}

/// Reason a long operation stopped early.
pub enum Interrupt {
    /// The caller's token fired.
    Cancelled,
    /// The daemon is shutting down (or all handles dropped).
    Shutdown,
    /// An abort/halt/stop command arrived; reply once bookkeeping is done.
    Abort(Reply<()>),
    /// A disconnect arrived.
    Disconnect(DisconnectReason, Reply<()>),
}

/// Command enums implement this so the actor can service them during long operations.
pub trait ActorCmd: Send + Sized + 'static {
    /// Answer with `Busy`.
    fn reject_busy(self);
    /// Map abort-like and disconnect commands to an [`Interrupt`].
    fn into_interrupt(self) -> Result<Interrupt, Self>;
}

impl ActorCmd for CommonCmd {
    fn reject_busy(self) {
        CommonCmd::reject_busy(self);
    }

    fn into_interrupt(self) -> Result<Interrupt, Self> {
        CommonCmd::into_interrupt(self)
    }
}

/// Why a [`Core::step`] ended early.
pub enum StepEnd {
    /// Interrupted.
    Int(Interrupt),
    /// The status read failed.
    Dev(DeviceError),
}

/// Boxed status post-processing hook.
type StatusFix<S> = Box<dyn Fn(&mut S) + Send>;

/// Shared actor state: the driver, the snapshot sender and bookkeeping.
pub struct Core<W: CommonDriver> {
    /// The wrapped driver.
    pub drv: W,
    /// Environment.
    pub ctx: ActorCtx,
    tx: Arc<watch::Sender<DeviceState<W::Caps, W::Status>>>,
    /// The actor loop should end.
    pub stop: bool,
    fix: Option<StatusFix<W::Status>>,
    /// Temporary overlay applied to every status while an operation is running.
    pub overlay: Option<StatusFix<W::Status>>,
}

impl<W: CommonDriver> Core<W> {
    /// New core publishing into `tx`.
    pub fn new(
        drv: W,
        ctx: ActorCtx,
        tx: Arc<watch::Sender<DeviceState<W::Caps, W::Status>>>,
        fix: Option<StatusFix<W::Status>>,
    ) -> Self {
        Self {
            drv,
            ctx,
            tx,
            stop: false,
            fix,
            overlay: None,
        }
    }

    /// Initial disconnected snapshot.
    pub fn initial_state(descriptor: DeviceDescriptor) -> DeviceState<W::Caps, W::Status> {
        DeviceState {
            connected: false,
            faulted: false,
            last_error: None,
            last_error_reason: None,
            device: descriptor,
            capabilities: None,
            status: None,
        }
    }

    /// Emit an event.
    pub fn emit(&self, e: EquipmentEvent) {
        self.ctx.emitter.emit(e);
    }

    fn publish_state(&self, changed: bool) {
        let kind = self.ctx.kind;
        self.emit(EquipmentEvent::StateChanged { kind });
        if changed && auxiliary(kind) {
            self.emit(EquipmentEvent::AuxiliaryStateChanged { kind });
        }
    }

    /// Whether connected.
    pub fn connected(&self) -> bool {
        self.tx.borrow().connected
    }

    /// Error unless connected.
    pub fn require_connected(&self) -> DeviceResult<()> {
        if self.connected() {
            Ok(())
        } else {
            Err(DeviceError::not_connected())
        }
    }

    /// Clone of the latest status.
    pub fn status(&self) -> Option<W::Status> {
        self.tx.borrow().status.clone()
    }

    /// Clone of the capabilities.
    pub fn caps(&self) -> Option<W::Caps> {
        self.tx.borrow().capabilities.clone()
    }

    /// Read the capabilities again and publish them.
    pub async fn reload_caps(&mut self) -> DeviceResult<()> {
        let caps = self.drv.c_capabilities().await?;
        self.tx.send_modify(|s| s.capabilities = Some(caps));
        self.publish_state(true);
        Ok(())
    }

    /// Connect the driver, read capabilities and status, publish, emit `Connected`.
    pub async fn connect(&mut self, ct: &CancellationToken) -> DeviceResult<()> {
        if self.connected() {
            return Ok(());
        }
        let opened = tokio::select! {
            r = self.drv.c_connect() => r,
            () = ct.cancelled() => Err(DeviceError::cancelled()),
        };
        if let Err(e) = opened {
            let _ = self.drv.c_disconnect().await;
            self.note(&e);
            return Err(e);
        }
        let setup = async {
            let caps = self.drv.c_capabilities().await?;
            let status = self.drv.c_status().await?;
            Ok::<_, DeviceError>((caps, status))
        };
        let prepared = tokio::select! {
            biased;
            () = ct.cancelled() => Err(DeviceError::cancelled()),
            result = setup => result,
        };
        match prepared {
            Ok((caps, mut status)) => {
                self.apply_hooks(&mut status);
                self.tx.send_modify(|s| {
                    s.connected = true;
                    s.last_error = None;
                    s.last_error_reason = None;
                    s.capabilities = Some(caps);
                    s.status = Some(status);
                });
                let d = self.ctx.descriptor.clone();
                self.emit(EquipmentEvent::Connected {
                    kind: self.ctx.kind,
                    device_id: d.id,
                    name: d.name,
                });
                self.publish_state(true);
                Ok(())
            }
            Err(e) => {
                let _ = self.drv.c_disconnect().await;
                self.note(&e);
                Err(e)
            }
        }
    }

    /// Disconnect and publish; emits `Disconnected` when it was connected.
    pub async fn disconnect(&mut self, reason: DisconnectReason) {
        if !self.connected() {
            return;
        }
        if let Err(e) = self.drv.c_disconnect().await {
            tracing::warn!(device = %self.ctx.descriptor.id, error = %e, "driver disconnect failed");
        }
        if self.ctx.claim.is_some() {
            self.stop = true;
        }
        self.overlay = None;
        self.tx.send_modify(|s| {
            s.connected = false;
            s.capabilities = None;
            s.status = None;
        });
        self.emit(EquipmentEvent::Disconnected {
            kind: self.ctx.kind,
            device_id: self.ctx.descriptor.id.clone(),
            reason,
        });
        self.publish_state(true);
    }

    fn note(&self, e: &DeviceError) {
        self.tx.send_modify(|s| {
            s.last_error = Some(e.message.clone());
            s.last_error_reason = explain::reason(e);
        });
    }

    fn apply_hooks(&self, status: &mut W::Status) {
        if let Some(f) = &self.fix {
            f(status);
        }
        if let Some(o) = &self.overlay {
            o(status);
        }
    }

    /// Read the status, apply hooks and publish. A `Disconnected` error marks the device
    /// lost and stops the actor.
    pub async fn refresh(&mut self) -> DeviceResult<W::Status> {
        match self.drv.c_status().await {
            Ok(mut st) => {
                self.apply_hooks(&mut st);
                let out = st.clone();
                let changed = auxiliary(self.ctx.kind) && {
                    let previous = self.tx.borrow();
                    previous.last_error.is_some() || previous.status.as_ref() != Some(&st)
                };
                self.tx.send_modify(|s| {
                    s.status = Some(st);
                    s.last_error = None;
                    s.last_error_reason = None;
                });
                self.publish_state(changed);
                Ok(out)
            }
            Err(e) => {
                self.report_error(&e).await;
                Err(e)
            }
        }
    }

    pub(crate) async fn report_error(&mut self, error: &DeviceError) {
        let lost = error.kind == ErrorKind::Disconnected;
        if !lost || W::INVALIDATE_STATUS_ON_ERROR {
            let changed = auxiliary(self.ctx.kind) && {
                let previous = self.tx.borrow();
                previous.last_error.as_deref() != Some(error.message.as_str())
                    || (W::INVALIDATE_STATUS_ON_ERROR && previous.status.is_some())
            };
            self.tx.send_modify(|s| {
                s.last_error = Some(error.message.clone());
                s.last_error_reason = explain::reason(error);
                if W::INVALIDATE_STATUS_ON_ERROR {
                    s.status = None;
                }
            });
            self.publish_state(changed);
        }
        if lost {
            self.disconnect(DisconnectReason::Lost).await;
            self.stop = true;
        }
    }

    /// Wait up to `wait` (servicing commands), then refresh the status.
    pub async fn step<C: ActorCmd>(
        &mut self,
        rx: &mut mpsc::Receiver<C>,
        ct: &CancellationToken,
        wait: Duration,
    ) -> Result<W::Status, StepEnd> {
        if let Some(i) = pause(rx, ct, &self.ctx.shutdown, wait).await {
            return Err(StepEnd::Int(i));
        }
        self.refresh().await.map_err(StepEnd::Dev)
    }

    /// Finish an interrupt after the driver has been told to stop.
    pub async fn settle(&mut self, i: Interrupt) {
        match i {
            Interrupt::Cancelled => {}
            Interrupt::Shutdown => self.stop = true,
            Interrupt::Abort(r) => {
                let _ = r.send(Ok(()));
            }
            Interrupt::Disconnect(reason, r) => {
                self.disconnect(reason).await;
                let _ = r.send(Ok(()));
            }
        }
    }

    pub(crate) fn require_capability(
        &self,
        enabled: impl FnOnce(&W::Caps) -> bool,
        label: &str,
    ) -> DeviceResult<()> {
        self.require_connected()?;
        let state = self.tx.borrow();
        let caps = state
            .capabilities
            .as_ref()
            .ok_or_else(DeviceError::not_connected)?;
        if !enabled(caps) {
            return Err(DeviceError::not_supported(label));
        }
        Ok(())
    }

    pub(crate) async fn finish_command(&mut self, result: DeviceResult<()>) -> DeviceResult<()> {
        match result {
            Ok(()) => self.refresh().await.map(|_| ()),
            Err(error) => {
                self.report_error(&error).await;
                Err(error)
            }
        }
    }

    // Only an accepted halt cancels the operation in response to an explicit halt command.
    pub(crate) async fn wait_for_motion<C: ActorCmd>(
        &mut self,
        rx: &mut mpsc::Receiver<C>,
        ct: &CancellationToken,
        can_halt: bool,
        done: impl Fn(&W::Status) -> DeviceResult<bool>,
    ) -> DeviceResult<()>
    where
        W: MotionDriver,
    {
        let wait = self.ctx.busy_interval();
        let mut step = self.refresh().await.map_err(StepEnd::Dev);
        loop {
            match step {
                Ok(status) => {
                    if done(&status)? {
                        return Ok(());
                    }
                }
                Err(StepEnd::Int(Interrupt::Abort(reply))) => {
                    let result = self.halt_motion(can_halt).await;
                    let accepted = result.is_ok();
                    let result = self.finish_command(result).await;
                    let _ = reply.send(result);
                    if !self.connected() {
                        return Err(gone());
                    }
                    if accepted {
                        return Err(DeviceError::cancelled());
                    }
                }
                Err(StepEnd::Int(interrupt)) => {
                    if self.halt_motion(can_halt).await.is_ok() {
                        let _ = self.refresh().await;
                    }
                    self.settle(interrupt).await;
                    return Err(DeviceError::cancelled());
                }
                Err(StepEnd::Dev(error)) => {
                    if self.connected() {
                        let _ = self.halt_motion(can_halt).await;
                    }
                    return Err(error);
                }
            }
            step = self.step(rx, ct, wait).await;
        }
    }

    async fn halt_motion(&mut self, supported: bool) -> DeviceResult<()>
    where
        W: MotionDriver,
    {
        if supported {
            self.drv.halt_motion().await
        } else {
            Err(DeviceError::not_supported("halt"))
        }
    }

    /// Serve a [`CommonCmd`].
    pub async fn common(&mut self, c: CommonCmd) {
        match c {
            CommonCmd::Connect { ct, reply } => {
                let r = self.connect(&ct).await;
                let _ = reply.send(r);
            }
            CommonCmd::Disconnect { reason, reply } => {
                self.disconnect(reason).await;
                let _ = reply.send(Ok(()));
            }
            CommonCmd::Properties { reply } => {
                let r = match self.require_connected() {
                    Ok(()) => self.drv.c_properties().await,
                    Err(e) => Err(e),
                };
                let _ = reply.send(r);
            }
            CommonCmd::SetProperties { values, reply } => {
                let r = match self.require_connected() {
                    Ok(()) => self.drv.c_set_properties(values).await,
                    Err(e) => Err(e),
                };
                if r.is_ok() {
                    let _ = self.refresh().await;
                }
                let _ = reply.send(r);
            }
        }
    }
}

/// Wait `d`, servicing the command queue: abort-like commands interrupt, others get `Busy`.
pub async fn pause<C: ActorCmd>(
    rx: &mut mpsc::Receiver<C>,
    ct: &CancellationToken,
    shutdown: &CancellationToken,
    d: Duration,
) -> Option<Interrupt> {
    let sleep = tokio::time::sleep(d);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            biased;
            () = ct.cancelled() => return Some(Interrupt::Cancelled),
            () = shutdown.cancelled() => return Some(Interrupt::Shutdown),
            () = &mut sleep => return None,
            cmd = rx.recv() => match cmd {
                None => return Some(Interrupt::Shutdown),
                Some(c) => match c.into_interrupt() {
                    Ok(i) => return Some(i),
                    Err(c) => c.reject_busy(),
                },
            },
        }
    }
}

/// A device actor: serves commands and polls.
pub trait Actor: Send + 'static {
    /// Command type.
    type Cmd: ActorCmd;
    /// Serve one command (may service `rx` itself during long operations).
    fn handle(
        &mut self,
        cmd: Self::Cmd,
        rx: &mut mpsc::Receiver<Self::Cmd>,
    ) -> impl Future<Output = ()> + Send;
    /// Periodic poll.
    fn poll(&mut self) -> impl Future<Output = ()> + Send;
    /// Whether the loop should end.
    fn stopping(&self) -> bool;
    /// Disconnect with `Shutdown` (called when the loop ends).
    fn shutdown(&mut self) -> impl Future<Output = ()> + Send;
}

/// Run the actor loop until shutdown, all handles dropped, or the device is lost.
pub async fn run<A: Actor>(
    mut actor: A,
    mut rx: mpsc::Receiver<A::Cmd>,
    interval: Duration,
    shutdown: CancellationToken,
) {
    let mut tick = tokio::time::interval(interval.max(Duration::from_millis(1)));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await;
    loop {
        tokio::select! {
            biased;
            () = shutdown.cancelled() => break,
            cmd = rx.recv() => match cmd {
                Some(c) => actor.handle(c, &mut rx).await,
                None => break,
            },
            _ = tick.tick() => actor.poll().await,
        }
        if actor.stopping() {
            break;
        }
    }
    actor.shutdown().await;
}

fn auxiliary(kind: DeviceKind) -> bool {
    matches!(
        kind,
        DeviceKind::Rotator
            | DeviceKind::Dome
            | DeviceKind::FlatDevice
            | DeviceKind::Switch
            | DeviceKind::Weather
            | DeviceKind::SafetyMonitor
    )
}

/// Spawn `run` on tokio under `catch_unwind`; a panic marks the device faulted.
pub fn spawn_actor<A: Actor, C: Clone + Send + Sync + 'static, S: Clone + Send + Sync + 'static>(
    actor: A,
    rx: mpsc::Receiver<A::Cmd>,
    ctx: &ActorCtx,
    tx: Arc<watch::Sender<DeviceState<C, S>>>,
) {
    let interval = ctx.poll_interval;
    let shutdown = ctx.shutdown.clone();
    let emitter = ctx.emitter.clone();
    let kind = ctx.kind;
    let id = ctx.descriptor.id.clone();
    tokio::spawn(async move {
        let r = AssertUnwindSafe(run(actor, rx, interval, shutdown))
            .catch_unwind()
            .await;
        if let Err(p) = r {
            let problem = p
                .downcast_ref::<&str>()
                .map(|s| (*s).to_owned())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "panic".to_owned());
            tracing::error!(device = %id, %problem, "device actor panicked");
            tx.send_modify(|s| {
                s.faulted = true;
                s.connected = false;
                s.last_error = Some(problem.clone());
                s.last_error_reason = Some(ErrorReason {
                    id: "device-driver-stopped".into(),
                    args: std::collections::BTreeMap::new(),
                });
                s.status = None;
            });
            emitter.emit(EquipmentEvent::Faulted {
                kind,
                device_id: id,
                problem,
            });
            emitter.emit(EquipmentEvent::StateChanged { kind });
            if auxiliary(kind) {
                emitter.emit(EquipmentEvent::AuxiliaryStateChanged { kind });
            }
        }
    });
}

/// Driver operation used to interrupt a motion.
pub(crate) trait MotionDriver: CommonDriver {
    fn halt_motion(&mut self) -> impl Future<Output = DeviceResult<()>> + Send;
}

/// Command handling for devices that use the common polling and shutdown lifecycle.
pub(crate) trait CommandDriver: CommonDriver + Sized {
    type Cmd: ActorCmd + From<CommonCmd>;

    fn handle_command(
        core: &mut Core<Self>,
        cmd: Self::Cmd,
        rx: &mut mpsc::Receiver<Self::Cmd>,
    ) -> impl Future<Output = ()> + Send;
}

struct DeviceActor<W: CommonDriver>(Core<W>);

impl<W: CommandDriver> Actor for DeviceActor<W> {
    type Cmd = W::Cmd;

    async fn handle(&mut self, cmd: Self::Cmd, rx: &mut mpsc::Receiver<Self::Cmd>) {
        W::handle_command(&mut self.0, cmd, rx).await;
    }

    async fn poll(&mut self) {
        if self.0.connected() {
            let _ = self.0.refresh().await;
        }
    }

    fn stopping(&self) -> bool {
        self.0.stop
    }

    async fn shutdown(&mut self) {
        self.0.disconnect(DisconnectReason::Shutdown).await;
    }
}

pub(crate) fn spawn_device<W: CommandDriver>(
    driver: W,
    ctx: ActorCtx,
) -> DeviceLink<W::Cmd, W::Caps, W::Status> {
    let (cmd_tx, cmd_rx) = mpsc::channel(32);
    let (state_tx, state_rx) = watch::channel(Core::<W>::initial_state(ctx.descriptor.clone()));
    let state_tx = Arc::new(state_tx);
    let handle = DeviceLink::new(cmd_tx, state_rx, ctx.kind, ctx.descriptor.clone());
    let actor = DeviceActor(Core::new(driver, ctx.clone(), state_tx.clone(), None));
    spawn_actor(actor, cmd_rx, &ctx, state_tx);
    handle
}
