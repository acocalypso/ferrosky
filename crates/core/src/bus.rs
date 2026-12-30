// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Broadcast event bus with sequence numbers and timestamps.

use crate::clock::Clock;
use parking_lot::Mutex;
use std::sync::Arc;
use tokio::sync::broadcast;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};

/// An event stamped with a monotonic sequence number and time.
#[derive(Clone, Debug)]
pub struct Stamped<E> {
    /// Monotonic sequence number (starts at 1).
    pub seq: u64,
    /// Emission time.
    pub at: jiff::Timestamp,
    /// The event.
    pub event: E,
}

/// Receiver of the events of an [`EventBus`].
///
/// The bus keeps each event once and its slots hold a pointer: a large capacity costs little
/// memory, and only the subscribers that take an event copy it.
#[derive(Debug)]
pub struct Subscription<E>(broadcast::Receiver<Arc<Stamped<E>>>);

impl<E: Clone> Subscription<E> {
    /// Wait for the next event.
    ///
    /// # Errors
    /// `Lagged` with the number of missed events, or `Closed` when the bus is gone.
    pub async fn recv(&mut self) -> Result<Stamped<E>, RecvError> {
        self.0.recv().await.map(Arc::unwrap_or_clone)
    }

    /// Take the next event when one is there.
    ///
    /// # Errors
    /// `Empty`, `Lagged` with the number of missed events, or `Closed` when the bus is gone.
    pub fn try_recv(&mut self) -> Result<Stamped<E>, TryRecvError> {
        self.0.try_recv().map(Arc::unwrap_or_clone)
    }

    /// Another subscription that starts with the next event.
    #[must_use]
    pub fn resubscribe(&self) -> Self {
        Self(self.0.resubscribe())
    }

    /// Number of events waiting.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether no event is waiting.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Multi-producer, multi-consumer event bus. Emitting never waits for receivers.
pub struct EventBus<E: Clone + Send + Sync + 'static> {
    tx: broadcast::Sender<Arc<Stamped<E>>>,
    seq: Arc<Mutex<u64>>,
    clock: Arc<dyn Clock>,
}

impl<E: Clone + Send + Sync + 'static> Clone for EventBus<E> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            seq: self.seq.clone(),
            clock: self.clock.clone(),
        }
    }
}

impl<E: Clone + Send + Sync + 'static> EventBus<E> {
    /// Create a bus whose subscribers buffer up to `capacity` events.
    #[must_use]
    pub fn new(capacity: usize, clock: Arc<dyn Clock>) -> Self {
        let (tx, _) = broadcast::channel(capacity.max(1));
        Self {
            tx,
            seq: Arc::new(Mutex::new(0)),
            clock,
        }
    }

    /// Emit an event; returns its sequence number. Fine with zero subscribers.
    ///
    /// Sequence numbers increase in delivery order, including with concurrent emitters.
    pub fn emit(&self, e: E) -> u64 {
        let at = self.clock.now();
        let mut seq = self.seq.lock();
        *seq += 1;
        let _ = self.tx.send(Arc::new(Stamped {
            seq: *seq,
            at,
            event: e,
        }));
        *seq
    }

    /// Subscribe to future events.
    #[must_use]
    pub fn subscribe(&self) -> Subscription<E> {
        Subscription(self.tx.subscribe())
    }

    /// Build an [`Emitter`] for a sub-event type, mapped into this bus event type.
    pub fn emitter<F: Clone + Send + 'static>(
        &self,
        map: impl Fn(F) -> E + Send + Sync + 'static,
    ) -> Emitter<F> {
        let bus = self.clone();
        Emitter::from_fn(move |f| {
            bus.emit(map(f));
        })
    }
}

/// Cheap, cloneable sink for events of type `F`.
#[derive(Clone)]
pub struct Emitter<F>(Arc<dyn Fn(F) + Send + Sync>);

impl<F> Emitter<F> {
    /// Emit an event.
    pub fn emit(&self, e: F) {
        (self.0)(e);
    }
    /// An emitter that discards everything.
    #[must_use]
    pub fn noop() -> Self {
        Self(Arc::new(|_| {}))
    }
    /// Wrap a closure.
    pub fn from_fn(f: impl Fn(F) + Send + Sync + 'static) -> Self {
        Self(Arc::new(f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ManualClock;

    fn bus(cap: usize) -> EventBus<u32> {
        EventBus::new(cap, Arc::new(ManualClock::default()))
    }

    #[test]
    fn emit_without_subscribers_is_fine_and_seq_monotonic() {
        let b = bus(4);
        assert_eq!(b.emit(1), 1);
        let mut rx = b.subscribe();
        assert_eq!(b.emit(2), 2);
        assert_eq!(b.emit(3), 3);
        let a = rx.try_recv().unwrap();
        let c = rx.try_recv().unwrap();
        assert!(a.seq < c.seq);
        assert_eq!((a.event, c.event), (2, 3));
        assert!(matches!(rx.try_recv(), Err(TryRecvError::Empty)));
    }

    #[tokio::test]
    async fn lagged_receiver_sees_lagged() {
        let b = bus(2);
        let mut rx = b.subscribe();
        for i in 0..10 {
            b.emit(i);
        }
        assert!(matches!(rx.recv().await, Err(RecvError::Lagged(_))));
        assert!(rx.recv().await.is_ok());
    }

    #[test]
    fn concurrent_emitters_deliver_in_sequence_order() {
        let bus = bus(512);
        let mut rx = bus.subscribe();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for value in 0..128 {
                        bus.emit(value);
                    }
                });
            }
        });
        for seq in 1..=512 {
            assert_eq!(rx.try_recv().unwrap().seq, seq);
        }
    }

    #[test]
    fn emitter_maps() {
        let b = bus(4);
        let mut rx = b.subscribe();
        let em = b.emitter(|s: String| u32::try_from(s.len()).unwrap());
        em.emit("abc".to_string());
        assert_eq!(rx.try_recv().unwrap().event, 3);
        Emitter::<u8>::noop().emit(1);
    }
}
