// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Star-field registration: triangle asterism matching with a deterministic RANSAC similarity
//! fit.
//!
//! Every star votes through the triangles it forms with its nearest neighbours. Two triangles
//! match when their side ratios agree, which does not depend on translation, rotation or scale.
//! The most voted star pairs are then combined two at a time into candidate similarities, and the
//! candidate with the most inliers is refined by a least-squares fit.

use std::collections::HashMap;

/// A similarity transform `p' = M p + t` with `M = [[a, -b], [b, a]]` (rotation and uniform
/// scale).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Similarity {
    /// `scale * cos(rotation)`.
    pub a: f64,
    /// `scale * sin(rotation)`.
    pub b: f64,
    /// Translation along x.
    pub tx: f64,
    /// Translation along y.
    pub ty: f64,
}

impl Similarity {
    /// The identity.
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        tx: 0.0,
        ty: 0.0,
    };

    /// Map a point.
    #[must_use]
    pub fn apply(&self, p: [f64; 2]) -> [f64; 2] {
        [
            self.a * p[0] - self.b * p[1] + self.tx,
            self.b * p[0] + self.a * p[1] + self.ty,
        ]
    }

    /// The inverse transform.
    #[must_use]
    pub fn inverse(&self) -> Self {
        let d = self.a * self.a + self.b * self.b;
        let (a, b) = (self.a / d, -self.b / d);
        Self {
            a,
            b,
            tx: -(a * self.tx - b * self.ty),
            ty: -(b * self.tx + a * self.ty),
        }
    }

    /// Uniform scale factor.
    #[must_use]
    pub fn scale(&self) -> f64 {
        self.a.hypot(self.b)
    }

    /// Rotation in degrees, counter-clockwise.
    #[must_use]
    pub fn rotation_deg(&self) -> f64 {
        self.b.atan2(self.a).to_degrees()
    }

    /// Length of the translation of the frame centre-less origin, in pixels.
    #[must_use]
    pub fn shift_px(&self) -> f64 {
        self.tx.hypot(self.ty)
    }

    /// Similarity through two point pairs `from[i] -> to[i]`; `None` for coincident points.
    fn from_two(from: [[f64; 2]; 2], to: [[f64; 2]; 2]) -> Option<Self> {
        let (dx, dy) = (from[1][0] - from[0][0], from[1][1] - from[0][1]);
        let (ex, ey) = (to[1][0] - to[0][0], to[1][1] - to[0][1]);
        let d = dx * dx + dy * dy;
        if d < 1e-12 {
            return None;
        }
        let a = (ex * dx + ey * dy) / d;
        let b = (ey * dx - ex * dy) / d;
        Some(Self {
            a,
            b,
            tx: to[0][0] - (a * from[0][0] - b * from[0][1]),
            ty: to[0][1] - (b * from[0][0] + a * from[0][1]),
        })
    }

    /// Least-squares similarity over `pairs` of `(from, to)`.
    fn fit(pairs: &[([f64; 2], [f64; 2])]) -> Option<Self> {
        if pairs.len() < 2 {
            return None;
        }
        let n = pairs.len() as f64;
        let (mut fx, mut fy, mut tx, mut ty) = (0.0, 0.0, 0.0, 0.0);
        for (f, t) in pairs {
            fx += f[0];
            fy += f[1];
            tx += t[0];
            ty += t[1];
        }
        let (fx, fy, tx, ty) = (fx / n, fy / n, tx / n, ty / n);
        let (mut num_a, mut num_b, mut den) = (0.0, 0.0, 0.0);
        for (f, t) in pairs {
            let (px, py) = (f[0] - fx, f[1] - fy);
            let (qx, qy) = (t[0] - tx, t[1] - ty);
            num_a += px * qx + py * qy;
            num_b += px * qy - py * qx;
            den += px * px + py * py;
        }
        if den < 1e-12 {
            return None;
        }
        let (a, b) = (num_a / den, num_b / den);
        Some(Self {
            a,
            b,
            tx: tx - (a * fx - b * fy),
            ty: ty - (b * fx + a * fy),
        })
    }
}

/// Tuning of [`register`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RegisterParams {
    /// Brightest stars of each list that take part.
    pub max_stars: usize,
    /// Nearest neighbours per star that form its triangles.
    pub neighbours: usize,
    /// Tolerance of the triangle side ratios.
    pub ratio_tolerance: f64,
    /// Distance in pixels under which a transformed star counts as matching.
    pub tolerance_px: f64,
    /// Fewest stars a list needs to be usable.
    pub min_stars: usize,
    /// Fewest matched stars of an accepted registration.
    pub min_inliers: usize,
    /// Smallest and largest accepted scale between the frames.
    pub scale_range: (f64, f64),
}

impl Default for RegisterParams {
    fn default() -> Self {
        Self {
            max_stars: 60,
            neighbours: 7,
            ratio_tolerance: 0.012,
            tolerance_px: 1.5,
            min_stars: 8,
            min_inliers: 6,
            scale_range: (0.8, 1.25),
        }
    }
}

/// Why two star lists could not be registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RegisterError {
    /// One list has fewer stars than [`RegisterParams::min_stars`].
    #[error("only {found} stars found, at least {needed} are needed")]
    TooFewStars {
        /// Stars in the shorter list.
        found: usize,
        /// Stars required.
        needed: usize,
    },
    /// No transform matched enough stars.
    #[error("the star pattern does not match the reference")]
    NoMatch,
}

/// A successful registration of a frame onto the reference.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Registration {
    /// Maps frame coordinates to reference coordinates.
    pub transform: Similarity,
    /// Stars of the frame that land on a reference star.
    pub inliers: usize,
    /// Root mean square distance of the inliers after the fit, in pixels.
    pub rms_px: f64,
}

struct Triangle {
    r0: f64,
    r1: f64,
    long: f64,
    v: [u16; 3],
}

fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn triangles(points: &[[f64; 2]], neighbours: usize) -> Vec<Triangle> {
    let n = points.len();
    let k = neighbours.min(n.saturating_sub(1));
    let mut keys: Vec<[u16; 3]> = Vec::with_capacity(n * k * k / 2);
    let mut near: Vec<(f64, u16)> = Vec::with_capacity(n);
    for i in 0..n {
        near.clear();
        near.extend(
            (0..n)
                .filter(|&j| j != i)
                .map(|j| (dist(points[i], points[j]), j as u16)),
        );
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        for x in 0..k.min(near.len()) {
            for y in x + 1..k.min(near.len()) {
                let mut key = [i as u16, near[x].1, near[y].1];
                key.sort_unstable();
                keys.push(key);
            }
        }
    }
    keys.sort_unstable();
    keys.dedup();
    let mut out = Vec::with_capacity(keys.len());
    for key in keys {
        let p = key.map(|i| points[usize::from(i)]);
        // The side opposite to each vertex orders the vertices consistently across frames.
        let mut sides = [
            (dist(p[1], p[2]), key[0]),
            (dist(p[0], p[2]), key[1]),
            (dist(p[0], p[1]), key[2]),
        ];
        sides.sort_by(|a, b| a.0.total_cmp(&b.0));
        let long = sides[2].0;
        if long < 1e-9 {
            continue;
        }
        let (r0, r1) = (sides[0].0 / long, sides[1].0 / long);
        // Thin or collinear triangles are too sensitive to centroid noise.
        if r0 < 0.12 || r0 + r1 < 1.04 {
            continue;
        }
        out.push(Triangle {
            r0,
            r1,
            long,
            v: [sides[0].1, sides[1].1, sides[2].1],
        });
    }
    out.sort_by(|a, b| a.r0.total_cmp(&b.r0));
    out
}

fn count_inliers(
    transform: &Similarity,
    frame: &[[f64; 2]],
    reference: &[[f64; 2]],
    tolerance: f64,
) -> usize {
    let limit = tolerance * tolerance;
    frame
        .iter()
        .filter(|&&star| {
            let p = transform.apply(star);
            reference.iter().any(|r| {
                let (dx, dy) = (r[0] - p[0], r[1] - p[1]);
                dx * dx + dy * dy <= limit
            })
        })
        .count()
}

fn matches(
    transform: &Similarity,
    frame: &[[f64; 2]],
    reference: &[[f64; 2]],
    tolerance: f64,
) -> Vec<([f64; 2], [f64; 2])> {
    let limit = tolerance * tolerance;
    let mut out = Vec::new();
    for &star in frame {
        let p = transform.apply(star);
        let nearest = reference
            .iter()
            .map(|r| {
                let (dx, dy) = (r[0] - p[0], r[1] - p[1]);
                (dx * dx + dy * dy, *r)
            })
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((d2, r)) = nearest
            && d2 <= limit
        {
            out.push((star, r));
        }
    }
    out
}

/// Register `frame` onto `reference`. Both lists hold star centroids from the brightest to the
/// faintest. The result maps frame coordinates to reference coordinates.
///
/// # Errors
/// [`RegisterError::TooFewStars`] or [`RegisterError::NoMatch`].
pub fn register(
    reference: &[[f64; 2]],
    frame: &[[f64; 2]],
    params: &RegisterParams,
) -> Result<Registration, RegisterError> {
    let needed = params.min_stars.max(params.min_inliers).max(4);
    let found = reference.len().min(frame.len());
    if found < needed {
        return Err(RegisterError::TooFewStars { found, needed });
    }
    let reference = &reference[..reference.len().min(params.max_stars)];
    let frame = &frame[..frame.len().min(params.max_stars)];

    let ref_tris = triangles(reference, params.neighbours);
    let frame_tris = triangles(frame, params.neighbours);
    let tol = params.ratio_tolerance;
    let mut votes: HashMap<(u16, u16), u32> = HashMap::new();
    for ft in &frame_tris {
        let start = ref_tris.partition_point(|t| t.r0 < ft.r0 - tol);
        for rt in ref_tris[start..].iter().take_while(|t| t.r0 <= ft.r0 + tol) {
            if (rt.r1 - ft.r1).abs() > tol {
                continue;
            }
            let scale = rt.long / ft.long;
            if scale < params.scale_range.0 || scale > params.scale_range.1 {
                continue;
            }
            for i in 0..3 {
                *votes.entry((rt.v[i], ft.v[i])).or_default() += 1;
            }
        }
    }
    let mut candidates: Vec<((u16, u16), u32)> = votes.into_iter().collect();
    candidates.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    candidates.truncate(24);

    let mut best: Option<(usize, Similarity)> = None;
    let min_gap = params.tolerance_px * 4.0;
    for (i, &((r1, f1), _)) in candidates.iter().enumerate() {
        for &((r2, f2), _) in &candidates[i + 1..] {
            if r1 == r2 || f1 == f2 {
                continue;
            }
            let from = [frame[usize::from(f1)], frame[usize::from(f2)]];
            let to = [reference[usize::from(r1)], reference[usize::from(r2)]];
            if dist(from[0], from[1]) < min_gap {
                continue;
            }
            let Some(t) = Similarity::from_two(from, to) else {
                continue;
            };
            if t.scale() < params.scale_range.0 || t.scale() > params.scale_range.1 {
                continue;
            }
            let inliers = count_inliers(&t, frame, reference, params.tolerance_px);
            if best.is_none_or(|(n, _)| inliers > n) {
                best = Some((inliers, t));
            }
        }
    }
    let Some((mut inliers, mut transform)) = best else {
        return Err(RegisterError::NoMatch);
    };
    if inliers < params.min_inliers {
        return Err(RegisterError::NoMatch);
    }
    let mut rms = 0.0;
    for _ in 0..3 {
        let pairs = matches(&transform, frame, reference, params.tolerance_px);
        let Some(fit) = Similarity::fit(&pairs) else {
            break;
        };
        transform = fit;
        inliers = pairs.len();
        rms = (pairs
            .iter()
            .map(|(f, r)| {
                let p = transform.apply(*f);
                (p[0] - r[0]).powi(2) + (p[1] - r[1]).powi(2)
            })
            .sum::<f64>()
            / pairs.len() as f64)
            .sqrt();
    }
    if inliers < params.min_inliers {
        return Err(RegisterError::NoMatch);
    }
    Ok(Registration {
        transform,
        inliers,
        rms_px: rms,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic uniform values in `[0, 1)`.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    fn field(count: usize, seed: u64) -> Vec<[f64; 2]> {
        let mut rng = Lcg(seed);
        (0..count)
            .map(|_| [rng.next() * 4000.0, rng.next() * 3000.0])
            .collect()
    }

    #[test]
    fn similarity_inverse_round_trips() {
        let t = Similarity {
            a: 0.98,
            b: 0.12,
            tx: 14.5,
            ty: -7.25,
        };
        let p = [123.0, 456.0];
        let back = t.inverse().apply(t.apply(p));
        assert!((back[0] - p[0]).abs() < 1e-9 && (back[1] - p[1]).abs() < 1e-9);
    }

    #[test]
    fn recovers_shift_rotation_and_scale_within_the_spec() {
        let reference = field(80, 7);
        let truth = Similarity {
            a: 1.001 * 0.3f64.to_radians().cos(),
            b: 1.001 * 0.3f64.to_radians().sin(),
            tx: 37.4,
            ty: -21.9,
        };
        // The frame sees the reference through the inverse of the truth.
        let inverse = truth.inverse();
        let mut rng = Lcg(99);
        let frame: Vec<[f64; 2]> = reference
            .iter()
            .map(|&p| {
                let q = inverse.apply(p);
                [
                    q[0] + (rng.next() - 0.5) * 0.1,
                    q[1] + (rng.next() - 0.5) * 0.1,
                ]
            })
            .collect();
        let found = register(&reference, &frame, &RegisterParams::default()).unwrap();
        let (dx, dy) = (found.transform.tx - truth.tx, found.transform.ty - truth.ty);
        assert!(dx.hypot(dy) < 0.1, "shift error {dx} {dy}");
        assert!((found.transform.rotation_deg() - truth.rotation_deg()).abs() < 0.01);
        assert!(found.inliers >= 60);
        assert!(found.rms_px < 0.1);
    }

    #[test]
    fn survives_missing_and_spurious_stars() {
        let reference = field(70, 3);
        let truth = Similarity {
            a: 0.0,
            b: -1.0, // 90 degrees
            tx: 3500.0,
            ty: 120.0,
        };
        let inverse = truth.inverse();
        let mut rng = Lcg(5);
        let mut frame: Vec<[f64; 2]> = reference
            .iter()
            .enumerate()
            .filter(|(i, _)| i % 4 != 0)
            .map(|(_, &p)| inverse.apply(p))
            .collect();
        for _ in 0..15 {
            frame.insert(
                (rng.next() * 40.0) as usize,
                [rng.next() * 3000.0, rng.next() * 3000.0],
            );
        }
        let found = register(&reference, &frame, &RegisterParams::default()).unwrap();
        assert!((found.transform.rotation_deg() + 90.0).abs() < 0.01);
        let p = found.transform.apply(inverse.apply([100.0, 200.0]));
        assert!((p[0] - 100.0).abs() < 0.1 && (p[1] - 200.0).abs() < 0.1);
    }

    #[test]
    fn too_few_stars_are_rejected() {
        let reference = field(80, 1);
        let frame = field(5, 2);
        assert!(matches!(
            register(&reference, &frame, &RegisterParams::default()),
            Err(RegisterError::TooFewStars { found: 5, .. })
        ));
    }

    #[test]
    fn unrelated_fields_do_not_match() {
        let reference = field(60, 11);
        let frame = field(60, 12);
        assert_eq!(
            register(&reference, &frame, &RegisterParams::default()),
            Err(RegisterError::NoMatch)
        );
    }
}
