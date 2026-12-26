// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine/Core/IntRect.cs

//! Integer rectangle with wxRect semantics.

use serde::{Deserialize, Serialize};

/// Integer rectangle (wxRect semantics: `right = x + width - 1`). `Default` is [`IntRect::EMPTY`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub struct IntRect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width in pixels.
    pub width: i32,
    /// Height in pixels.
    pub height: i32,
}

impl IntRect {
    /// The empty rectangle (all zero).
    pub const EMPTY: Self = Self {
        x: 0,
        y: 0,
        width: 0,
        height: 0,
    };

    /// A rectangle.
    #[must_use]
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// True when width or height is not positive.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    /// Left edge (`x`).
    #[must_use]
    pub fn left(&self) -> i32 {
        self.x
    }

    /// Top edge (`y`).
    #[must_use]
    pub fn top(&self) -> i32 {
        self.y
    }

    /// Right edge, inclusive.
    #[must_use]
    pub fn right(&self) -> i32 {
        self.x + self.width - 1
    }

    /// Bottom edge, inclusive.
    #[must_use]
    pub fn bottom(&self) -> i32 {
        self.y + self.height - 1
    }

    /// True when the integer point lies inside.
    #[must_use]
    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && x <= self.right() && y >= self.y && y <= self.bottom()
    }

    /// True when the point lies inside (C# `Contains(double, double)`).
    #[must_use]
    pub fn contains_f(&self, x: f64, y: f64) -> bool {
        x >= f64::from(self.x)
            && x <= f64::from(self.right())
            && y >= f64::from(self.y)
            && y <= f64::from(self.bottom())
    }

    /// Intersection, [`IntRect::EMPTY`] when the rectangles do not overlap.
    #[must_use]
    pub fn intersect(&self, o: Self) -> Self {
        let l = self.left().max(o.left());
        let t = self.top().max(o.top());
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r < l || b < t {
            Self::EMPTY
        } else {
            Self::new(l, t, r - l + 1, b - t + 1)
        }
    }

    /// Shrinks the rectangle by `d` on every side.
    #[must_use]
    pub fn deflate(&self, d: i32) -> Self {
        Self::new(
            self.x + d,
            self.y + d,
            self.width - 2 * d,
            self.height - 2 * d,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wx_semantics() {
        let r = IntRect::new(10, 20, 5, 4);
        assert_eq!((r.right(), r.bottom()), (14, 23));
        assert!(r.contains(14, 23));
        assert!(!r.contains(15, 23));
        assert!(r.contains_f(14.0, 20.5));
        assert!(!r.contains_f(14.5, 20.5));
        assert_eq!(
            r.intersect(IntRect::new(12, 22, 10, 10)),
            IntRect::new(12, 22, 3, 2)
        );
        assert_eq!(r.intersect(IntRect::new(100, 100, 1, 1)), IntRect::EMPTY);
        assert_eq!(r.deflate(1), IntRect::new(11, 21, 3, 2));
        assert!(IntRect::default().is_empty());
    }
}
