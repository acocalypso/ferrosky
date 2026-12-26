// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Bounded event journal with sequence numbers, keyed coalescing and gap detection.
//!
//! Used by the event layer (T11) and the API's `EventSource` to implement `resumeAfter`
//! replay (API.md §7).

use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use tokio::sync::broadcast;

/// Ring buffer of `(seq, item)` pairs.
///
/// Items pushed with a `key` replace the previous item carrying the same key (the
/// "latest value wins" rule for continuous topics); relative order of the survivors is
/// preserved. When capacity is exceeded the oldest item is evicted and replay requests that
/// start before it report a gap.
pub struct Journal<T: Clone> {
    inner: Mutex<Inner<T>>,
    capacity: usize,
    published: broadcast::Sender<T>,
}

struct Inner<T> {
    items: VecDeque<Entry<T>>,
    /// key -> seq of the live entry for that key.
    keyed: HashMap<String, u64>,
    last_seq: u64,
    /// Highest seq evicted by overflow (not by coalescing); 0 if none.
    evicted_through: u64,
}

struct Entry<T> {
    seq: u64,
    key: Option<String>,
    item: T,
}

impl<T: Clone> Journal<T> {
    /// Create a journal holding at most `capacity` items (minimum 1).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            inner: Mutex::new(Inner {
                items: VecDeque::new(),
                keyed: HashMap::new(),
                last_seq: 0,
                evicted_through: 0,
            }),
            capacity: capacity.max(1),
            published: broadcast::channel(1024).0,
        }
    }

    /// Append an item. `seq` must be greater than every previously pushed seq; a keyed item
    /// replaces the earlier item with the same key.
    pub fn push(&self, seq: u64, key: Option<String>, item: T) {
        let mut g = self.inner.lock();
        if let Some(k) = &key
            && let Some(old) = g.keyed.insert(k.clone(), seq)
            && let Ok(i) = g.items.binary_search_by_key(&old, |e| e.seq)
        {
            g.items.remove(i);
        }
        let live = (self.published.receiver_count() > 0).then(|| item.clone());
        g.last_seq = g.last_seq.max(seq);
        g.items.push_back(Entry { seq, key, item });
        while g.items.len() > self.capacity {
            if let Some(e) = g.items.pop_front() {
                g.evicted_through = g.evicted_through.max(e.seq);
                if let Some(k) = &e.key
                    && g.keyed.get(k) == Some(&e.seq)
                {
                    g.keyed.remove(k);
                }
            }
        }
        if let Some(live) = live {
            let _ = self.published.send(live);
        }
    }

    /// Subscribe to live items. Every delivered item has already been committed to this journal.
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<T> {
        let _guard = self.inner.lock();
        self.published.subscribe()
    }

    /// Mark an upstream loss so a resume cursor crossing it reports a gap.
    pub fn mark_gap(&self, through: u64) {
        let mut g = self.inner.lock();
        g.evicted_through = g.evicted_through.max(through);
        g.last_seq = g.last_seq.max(through);
    }

    /// All items with a sequence number greater than `seq`, in order.
    ///
    /// `Err((from, to))` reports a gap: events `from..=to` were evicted and can no longer be
    /// replayed (`from = seq + 1`, `to` = highest evicted seq). Clients should re-read snapshots.
    pub fn after(&self, seq: u64) -> Result<Vec<(u64, T)>, (u64, u64)> {
        let g = self.inner.lock();
        if seq < g.evicted_through {
            return Err((seq + 1, g.evicted_through));
        }
        Ok(g.items
            .iter()
            .filter(|e| e.seq > seq)
            .map(|e| (e.seq, e.item.clone()))
            .collect())
    }

    /// Highest sequence number pushed so far (0 when empty).
    #[must_use]
    pub fn last_seq(&self) -> u64 {
        self.inner.lock().last_seq
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replays_in_order() {
        let j = Journal::new(10);
        for i in 1..=5u64 {
            j.push(i, None, i * 10);
        }
        assert_eq!(j.last_seq(), 5);
        assert_eq!(j.after(0).unwrap().len(), 5);
        assert_eq!(j.after(3).unwrap(), vec![(4, 40), (5, 50)]);
        assert_eq!(j.after(5).unwrap(), vec![]);
        assert_eq!(j.after(99).unwrap(), vec![]);
    }

    #[test]
    fn keyed_coalescing_keeps_latest_and_order() {
        let j = Journal::new(10);
        j.push(1, Some("a".into()), "a1");
        j.push(2, None, "x");
        j.push(3, Some("a".into()), "a2");
        j.push(4, Some("b".into()), "b1");
        j.push(5, Some("a".into()), "a3");
        assert_eq!(j.after(0).unwrap(), vec![(2, "x"), (4, "b1"), (5, "a3")]);
        // coalescing is not a gap
        assert!(j.after(1).is_ok());
    }

    #[test]
    fn overflow_reports_gap() {
        let j = Journal::new(3);
        for i in 1..=6u64 {
            j.push(i, None, i);
        }
        assert_eq!(j.after(0), Err((1, 3)));
        assert_eq!(j.after(1), Err((2, 3)));
        assert_eq!(j.after(3).unwrap(), vec![(4, 4), (5, 5), (6, 6)]);
        assert_eq!(j.after(5).unwrap(), vec![(6, 6)]);
    }

    #[test]
    fn keyed_overflow_does_not_leak_keys() {
        let j = Journal::new(2);
        j.push(1, Some("k".into()), 1);
        j.push(2, None, 2);
        j.push(3, None, 3); // evicts seq 1 (key k)
        j.push(4, Some("k".into()), 4);
        assert_eq!(j.after(2).unwrap(), vec![(3, 3), (4, 4)]);
    }
}
