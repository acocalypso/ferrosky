// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Sets of half-open time intervals `[start, end)`: sorted, disjoint and merged. Visibility
//! windows are computed by intersecting and subtracting these sets.

use std::time::Duration;

use ferrosky_astrometry::{Crossing, CrossingDirection};
use jiff::{SignedDuration, Timestamp};

/// A set of half-open `[start, end)` intervals, sorted, disjoint and merged (touching intervals
/// are one interval). Empty intervals are never stored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IntervalSet(Vec<[Timestamp; 2]>);

fn signed(by: Duration) -> SignedDuration {
    SignedDuration::try_from(by).unwrap_or(SignedDuration::MAX)
}

impl IntervalSet {
    /// The empty set.
    #[must_use]
    pub const fn empty() -> Self {
        Self(Vec::new())
    }

    /// One interval; empty when `end <= start`.
    #[must_use]
    pub fn span(start: Timestamp, end: Timestamp) -> Self {
        if end > start {
            Self(vec![[start, end]])
        } else {
            Self::empty()
        }
    }

    /// Build a set from arbitrary intervals: empty ones are dropped, the rest sorted and merged.
    #[must_use]
    pub fn from_intervals(intervals: impl IntoIterator<Item = [Timestamp; 2]>) -> Self {
        let mut all: Vec<_> = intervals.into_iter().filter(|[s, e]| e > s).collect();
        all.sort_unstable();
        let mut merged: Vec<[Timestamp; 2]> = Vec::with_capacity(all.len());
        for [start, end] in all {
            match merged.last_mut() {
                Some(last) if start <= last[1] => last[1] = last[1].max(end),
                _ => merged.push([start, end]),
            }
        }
        Self(merged)
    }

    /// The span of `[start, end)` where a function is above its threshold, from the function's
    /// state at `start` and its crossings in chronological order.
    #[must_use]
    pub fn from_crossings(
        start: Timestamp,
        end: Timestamp,
        above_at_start: bool,
        crossings: &[Crossing],
    ) -> Self {
        let mut spans = Vec::new();
        let mut opening = above_at_start.then_some(start);
        for crossing in crossings {
            match crossing.direction {
                CrossingDirection::Rising => {
                    if opening.is_none() {
                        opening = Some(crossing.at);
                    }
                }
                CrossingDirection::Falling => {
                    if let Some(open) = opening.take() {
                        spans.push([open, crossing.at]);
                    }
                }
            }
        }
        if let Some(open) = opening {
            spans.push([open, end]);
        }
        Self::from_intervals(spans.into_iter().map(|[s, e]| [s.max(start), e.min(end)]))
    }

    /// The intervals, sorted and disjoint.
    #[must_use]
    pub fn intervals(&self) -> &[[Timestamp; 2]] {
        &self.0
    }

    /// `true` when the set holds no interval.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Instants in both sets.
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Self {
        let (mut i, mut j) = (0, 0);
        let mut out = Vec::new();
        while i < self.0.len() && j < other.0.len() {
            let [a0, a1] = self.0[i];
            let [b0, b1] = other.0[j];
            let (start, end) = (a0.max(b0), a1.min(b1));
            if start < end {
                out.push([start, end]);
            }
            if a1 < b1 {
                i += 1;
            } else {
                j += 1;
            }
        }
        Self(out)
    }

    /// Instants in either set.
    #[must_use]
    pub fn union(&self, other: &Self) -> Self {
        Self::from_intervals(self.0.iter().chain(&other.0).copied())
    }

    /// Instants in this set and not in `other`.
    #[must_use]
    pub fn subtract(&self, other: &Self) -> Self {
        let mut out = Vec::new();
        let mut j = 0;
        for &[start, end] in &self.0 {
            let mut cursor = start;
            while j < other.0.len() && other.0[j][1] <= cursor {
                j += 1;
            }
            let mut k = j;
            while k < other.0.len() && other.0[k][0] < end {
                let [b0, b1] = other.0[k];
                if b0 > cursor {
                    out.push([cursor, b0]);
                }
                cursor = cursor.max(b1);
                k += 1;
            }
            if cursor < end {
                out.push([cursor, end]);
            }
        }
        Self(out)
    }

    /// Cut `by` off both ends of every interval; intervals shorter than `2 * by` vanish.
    #[must_use]
    pub fn shrink(&self, by: Duration) -> Self {
        let by = signed(by);
        Self::from_intervals(self.0.iter().filter_map(|&[start, end]| {
            let start = start.checked_add(by).ok()?;
            let end = end.checked_sub(by).ok()?;
            (end > start).then_some([start, end])
        }))
    }

    /// Keep only intervals of at least `min`.
    #[must_use]
    pub fn drop_shorter_than(&self, min: Duration) -> Self {
        let min = signed(min);
        Self(
            self.0
                .iter()
                .copied()
                .filter(|[s, e]| e.duration_since(*s) >= min)
                .collect(),
        )
    }

    /// Whether `t` lies in an interval (start inclusive, end exclusive).
    #[must_use]
    pub fn contains(&self, t: Timestamp) -> bool {
        self.end_of_containing(t).is_some()
    }

    /// Start of the first interval that begins strictly after `after`.
    #[must_use]
    pub fn next_start(&self, after: Timestamp) -> Option<Timestamp> {
        let index = self.0.partition_point(|[s, _]| *s <= after);
        self.0.get(index).map(|[s, _]| *s)
    }

    /// End of the interval containing `t`.
    #[must_use]
    pub fn end_of_containing(&self, t: Timestamp) -> Option<Timestamp> {
        let index = self.0.partition_point(|[s, _]| *s <= t);
        let [_, end] = *self.0.get(index.checked_sub(1)?)?;
        (t < end).then_some(end)
    }

    /// Sum of all interval lengths.
    #[must_use]
    pub fn total(&self) -> Duration {
        self.0
            .iter()
            .map(|[s, e]| Duration::try_from(e.duration_since(*s)).unwrap_or_default())
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(seconds: i64) -> Timestamp {
        Timestamp::from_second(1_800_000_000 + seconds).unwrap()
    }

    fn set(spans: &[(i64, i64)]) -> IntervalSet {
        IntervalSet::from_intervals(spans.iter().map(|&(s, e)| [t(s), t(e)]))
    }

    fn crossing(at: i64, direction: CrossingDirection) -> Crossing {
        Crossing {
            at: t(at),
            direction,
        }
    }

    /// Deterministic pseudo-random sets for property checks.
    fn random_set(seed: &mut u64) -> IntervalSet {
        let mut next = || {
            *seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            i64::try_from(*seed >> 33).unwrap()
        };
        let count = next() % 6;
        IntervalSet::from_intervals((0..count).map(|_| {
            let start = next() % 1000;
            [t(start), t(start + next() % 200)]
        }))
    }

    #[test]
    fn construction_sorts_merges_and_drops_empty() {
        let s = set(&[(50, 60), (0, 10), (10, 20), (30, 30), (55, 70)]);
        assert_eq!(s.intervals(), &[[t(0), t(20)], [t(50), t(70)]]);
        assert!(IntervalSet::span(t(5), t(5)).is_empty());
        assert!(IntervalSet::empty().is_empty());
    }

    #[test]
    fn intersect_subtract_union_basics() {
        let a = set(&[(0, 100), (200, 300)]);
        let b = set(&[(50, 250)]);
        assert_eq!(a.intersect(&b), set(&[(50, 100), (200, 250)]));
        assert_eq!(a.subtract(&b), set(&[(0, 50), (250, 300)]));
        assert_eq!(a.union(&b), set(&[(0, 300)]));
        assert!(a.intersect(&IntervalSet::empty()).is_empty());
        assert_eq!(a.subtract(&IntervalSet::empty()), a);
        assert!(IntervalSet::empty().subtract(&a).is_empty());
    }

    #[test]
    fn subtract_with_a_hole_inside_one_interval() {
        let a = set(&[(0, 100)]);
        let b = set(&[(10, 20), (30, 40), (90, 200)]);
        assert_eq!(a.subtract(&b), set(&[(0, 10), (20, 30), (40, 90)]));
    }

    #[test]
    fn touching_intervals_merge_but_stay_half_open() {
        let s = set(&[(0, 10)]).union(&set(&[(10, 20)]));
        assert_eq!(s.intervals().len(), 1);
        assert!(s.contains(t(0)));
        assert!(!s.contains(t(20)));
        assert!(set(&[(0, 10)]).intersect(&set(&[(10, 20)])).is_empty());
    }

    #[test]
    fn from_crossings_handles_start_state_and_night_end() {
        let rising = crossing(100, CrossingDirection::Rising);
        let falling = crossing(300, CrossingDirection::Falling);
        assert_eq!(
            IntervalSet::from_crossings(t(0), t(1000), false, &[rising, falling]),
            set(&[(100, 300)])
        );
        let rising_again = crossing(600, CrossingDirection::Rising);
        assert_eq!(
            IntervalSet::from_crossings(t(0), t(1000), true, &[falling, rising_again]),
            set(&[(0, 300), (600, 1000)])
        );
        // Window across the night end: still above at the end.
        assert_eq!(
            IntervalSet::from_crossings(t(0), t(1000), false, &[rising]),
            set(&[(100, 1000)])
        );
        assert_eq!(
            IntervalSet::from_crossings(t(0), t(1000), true, &[]),
            set(&[(0, 1000)])
        );
        assert!(IntervalSet::from_crossings(t(0), t(1000), false, &[]).is_empty());
    }

    #[test]
    fn shrink_and_drop_shorter() {
        let s = set(&[(0, 100), (200, 210)]);
        assert_eq!(s.shrink(Duration::from_secs(10)), set(&[(10, 90)]));
        assert_eq!(
            s.drop_shorter_than(Duration::from_secs(50)),
            set(&[(0, 100)])
        );
        assert_eq!(s.drop_shorter_than(Duration::from_secs(10)), s);
        assert_eq!(s.total(), Duration::from_secs(110));
    }

    #[test]
    fn lookups() {
        let s = set(&[(0, 100), (200, 300)]);
        assert_eq!(s.next_start(t(-5)), Some(t(0)));
        assert_eq!(s.next_start(t(0)), Some(t(200)));
        assert_eq!(s.next_start(t(250)), None);
        assert_eq!(s.end_of_containing(t(50)), Some(t(100)));
        assert_eq!(s.end_of_containing(t(100)), None);
        assert_eq!(s.end_of_containing(t(-1)), None);
        assert!(s.contains(t(299)));
    }

    #[test]
    fn properties_hold_on_random_sets() {
        let mut seed = 7;
        for _ in 0..300 {
            let (a, b) = (random_set(&mut seed), random_set(&mut seed));
            assert_eq!(a.intersect(&b), b.intersect(&a));
            assert_eq!(a.union(&b), b.union(&a));
            assert_eq!(a.subtract(&b).union(&a.intersect(&b)), a);
            assert!(a.subtract(&b).intersect(&b).is_empty());
            let by = Duration::from_secs(7);
            assert!(a.shrink(by).total() <= a.total());
            assert_eq!(a.shrink(by).subtract(&a), IntervalSet::empty());
            let mut last = None;
            for probe in (-10..1300).step_by(37) {
                let next = a.next_start(t(probe));
                if let (Some(prev), Some(now)) = (last, next) {
                    assert!(now >= prev, "next_start must be monotonic");
                }
                if next.is_some() {
                    last = next;
                }
            }
        }
    }
}
