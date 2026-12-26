// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Copyright (c) 2019-2023 Don Cross
// Ported-From: celestia-atlas@679cb16d0e1d177ccf830db543d1245047f0674e vendor/astronomy-engine-2.1.19.esm.js

//! Pluto's barycentric gravity simulation with state interpolation.

use std::sync::OnceLock;

use super::coefficients::{JUPITER, NEPTUNE, PLUTO_STATES, SATURN, URANUS};
use super::{Vec3, planet};

const STEP: f64 = 146.0;
const STEPS: usize = 200;
const SPAN: f64 = STEP * STEPS as f64;
const SEGMENTS: usize = PLUTO_STATES.len() - 1;
const GM_SUN: f64 = 2.959_122_082_855_911e-4;
const GM_PLANETS: [f64; 4] = [
    2.825_345_909_524_226e-7,
    8.459_715_185_680_659e-8,
    1.292_024_916_781_969e-8,
    1.524_358_900_784_276e-8,
];

#[derive(Clone, Copy)]
struct Gravity {
    tt: f64,
    position: Vec3,
    velocity: Vec3,
    acceleration: Vec3,
}

type Segment = Vec<Gravity>;
static CACHE: [OnceLock<Segment>; SEGMENTS] = [const { OnceLock::new() }; SEGMENTS];

struct MajorBodies {
    sun: Vec3,
    planets: [Vec3; 4],
}

impl MajorBodies {
    fn at(tt: f64) -> Self {
        let position = [JUPITER, SATURN, URANUS, NEPTUNE].map(|model| planet(model, tt));
        let ssb = position
            .into_iter()
            .zip(GM_PLANETS)
            .fold(Vec3::ZERO, |sum, (p, gm)| sum + p * (gm / (GM_SUN + gm)));
        Self {
            sun: ssb * -1.0,
            planets: position.map(|p| p - ssb),
        }
    }

    fn acceleration(&self, position: Vec3) -> Vec3 {
        let gravity = |body: Vec3, gm| {
            let delta = body - position;
            let radius_squared = delta.squared();
            delta * (gm / (radius_squared * radius_squared.sqrt()))
        };
        self.planets
            .into_iter()
            .zip(GM_PLANETS)
            .fold(gravity(self.sun, GM_SUN), |sum, (p, gm)| {
                sum + gravity(p, gm)
            })
    }
}

fn sun_velocity(tt: f64) -> Vec3 {
    // The finite difference affects only the initial barycentric velocity, not the orbit
    // evaluated at each integration step.
    const H: f64 = 0.01;
    (MajorBodies::at(tt + H).sun - MajorBodies::at(tt - H).sun) * (0.5 / H)
}

fn from_table(index: usize) -> Gravity {
    let (tt, position, velocity) = PLUTO_STATES[index];
    let bary = MajorBodies::at(tt);
    let position = Vec3(position) + bary.sun;
    let velocity = Vec3(velocity) + sun_velocity(tt);
    Gravity {
        tt,
        position,
        velocity,
        acceleration: bary.acceleration(position),
    }
}

fn extrapolate(state: Gravity, days: f64, acceleration: Vec3) -> Vec3 {
    state.position + (state.velocity + acceleration * (days * 0.5)) * days
}

fn advance(state: Gravity, tt: f64) -> Gravity {
    let days = tt - state.tt;
    let bary = MajorBodies::at(tt);
    let guess = extrapolate(state, days, state.acceleration);
    let mean = (state.acceleration + bary.acceleration(guess)) * 0.5;
    let position = extrapolate(state, days, mean);
    Gravity {
        tt,
        position,
        velocity: state.velocity + mean * days,
        acceleration: bary.acceleration(position),
    }
}

fn mix(a: Vec3, b: Vec3, fraction: f64) -> Vec3 {
    a * (1.0 - fraction) + b * fraction
}

fn make_segment(index: usize) -> Segment {
    let first = from_table(index);
    let last = from_table(index + 1);
    let mut forward = Vec::with_capacity(STEPS + 1);
    forward.push(first);
    for i in 1..STEPS {
        forward.push(advance(forward[i - 1], first.tt + i as f64 * STEP));
    }
    forward.push(last);

    let mut backward = last;
    for (i, state) in forward.iter_mut().enumerate().take(STEPS).skip(1).rev() {
        backward = advance(backward, state.tt);
        let blend = i as f64 / STEPS as f64;
        state.position = mix(state.position, backward.position, blend);
        state.velocity = mix(state.velocity, backward.velocity, blend);
        state.acceleration = mix(state.acceleration, backward.acceleration, blend);
    }
    forward
}

pub(super) fn heliocentric(tt: f64) -> Option<Vec3> {
    let t0 = PLUTO_STATES.first()?.0;
    let end = PLUTO_STATES.last()?.0;
    if !(t0..=end).contains(&tt) {
        return None;
    }
    #[allow(clippy::cast_sign_loss)] // The range check above establishes a nonnegative index.
    let index = (((tt - t0) / SPAN) as usize).min(SEGMENTS - 1);
    let segment = CACHE[index].get_or_init(|| make_segment(index));
    #[allow(clippy::cast_sign_loss)] // Segment selection ensures a nonnegative time offset.
    let index = (((tt - segment[0].tt) / STEP).max(0.0) as usize).min(STEPS - 1);
    let first = segment[index];
    let second = segment[index + 1];
    let mean_acceleration = (first.acceleration + second.acceleration) * 0.5;
    let a = extrapolate(first, tt - first.tt, mean_acceleration);
    let b = extrapolate(second, tt - second.tt, mean_acceleration);
    Some(mix(a, b, (tt - first.tt) / STEP) - MajorBodies::at(tt).sun)
}
