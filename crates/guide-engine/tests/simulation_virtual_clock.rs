// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2025-2026 Nico Trost and the PI.N.S. contributors
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors
// Ported-From: pins@52bd641adc85d55421014d7cd41e164380dfbbe6 NINA.GuideEngine.Test/Simulation/VirtualClockTests.cs

//! Port of `Simulation/VirtualClockTests.cs`.

use std::time::Duration;

use ferrosky_guide_engine::core::{Cancelled, Clock};
use ferrosky_guide_engine::simulation::VirtualClock;
use futures::FutureExt;
use tokio_util::sync::CancellationToken;

fn ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

#[test]
fn delay_advances_time_instantly_and_completes_synchronously() {
    let clock = VirtualClock::default();
    let start = clock.utc_now();
    let ct = CancellationToken::new();

    let task = clock.delay(ms(1500), &ct);

    // The time moved at the call, before the future is polled, and the future is ready.
    assert_eq!(clock.elapsed_ms(), 1500);
    assert_eq!(task.now_or_never(), Some(Ok(())));
    assert!((clock.elapsed_seconds() - 1.5).abs() < f64::EPSILON);
    assert_eq!(
        clock.utc_now(),
        start + jiff::SignedDuration::from_millis(1500)
    );
}

#[test]
fn zero_negative_and_cancelled_delays_do_not_advance() {
    let clock = VirtualClock::default();
    let none = CancellationToken::new();
    assert_eq!(
        clock.delay(Duration::ZERO, &none).now_or_never(),
        Some(Ok(()))
    );
    // `std::time::Duration` cannot be negative, so the C# `TimeSpan.FromSeconds(-1)` case has no
    // Rust counterpart.

    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let result = clock
        .delay(Duration::from_secs(1), &cancelled)
        .now_or_never();

    assert_eq!(result, Some(Err(Cancelled)));
    assert_eq!(clock.elapsed(), Duration::ZERO);
    assert_eq!(clock.delay_count(), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn concurrent_delays_are_serialised() {
    let clock = VirtualClock::default();
    let ct = CancellationToken::new();
    let (a, b) = futures::join!(clock.delay(ms(100), &ct), clock.delay(ms(200), &ct));
    assert_eq!((a, b), (Ok(()), Ok(())));
    assert_eq!(clock.elapsed_ms(), 300);
}

#[test]
fn advance_is_thread_safe() {
    let clock = VirtualClock::default();
    std::thread::scope(|s| {
        for _ in 0..10 {
            s.spawn(|| {
                for _ in 0..1000 {
                    clock.advance(ms(1));
                }
            });
        }
    });
    assert_eq!(clock.elapsed_ms(), 10000);
}

#[test]
fn advance_to_never_goes_back() {
    let clock = VirtualClock::default();
    clock.advance_to(Duration::from_secs(5));
    clock.advance_to(Duration::from_secs(3));
    assert_eq!(clock.elapsed(), Duration::from_secs(5));
}

#[test]
fn cancel_at_fires_when_virtual_time_reaches_deadline() {
    let clock = VirtualClock::default();
    let token = clock.cancel_at(Duration::from_secs(10));
    clock.advance(ms(9999));
    assert!(!token.is_cancelled());
    clock.advance(ms(1));
    assert!(token.is_cancelled());

    assert!(clock.cancel_at(Duration::from_secs(1)).is_cancelled());
}

async fn run_loop() -> Vec<i64> {
    let clock = VirtualClock::default();
    let ct = clock.cancel_at(Duration::from_secs(60));
    let mut stamps = Vec::new();
    let mut i = 0u64;
    loop {
        let d = ms(1000 + (i % 7) * 13);
        i += 1;
        if clock.delay(d, &ct).await.is_err() {
            break;
        }
        stamps.push(clock.elapsed_ms());
    }
    stamps
}

#[tokio::test(flavor = "current_thread")]
async fn async_loop_driven_by_virtual_clock_is_deterministic() {
    let a = run_loop().await;
    let b = run_loop().await;
    assert_eq!(a, b);
    assert!(*a.last().unwrap() >= 60000);
}

#[test]
fn now_seconds_uses_full_resolution_for_virtual_clock() {
    let clock = VirtualClock::default();
    clock.advance(Duration::from_nanos(12345 * 100));
    let c: &dyn Clock = &clock;
    assert!((c.now_seconds() - 0.001_234_5).abs() < 1e-12);
}
