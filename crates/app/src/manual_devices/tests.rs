// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use ferrosky_core::bus::Emitter;
use ferrosky_core::clock::SystemClock;
use ferrosky_equipment::{FilterWheelHandle, RotatorHandle};
use ferrosky_profile::settings::FilterSettings;
use uuid::Uuid;

use super::*;
use crate::prompt::Prompt;

struct Rig {
    _data: tempfile::TempDir,
    prompts: Arc<PromptService>,
    profiles: Arc<ProfileStore>,
    provider: ManualProvider,
}

impl Rig {
    fn new(filters: &[&str]) -> Self {
        let data = tempfile::tempdir().unwrap();
        let profiles = Arc::new(ProfileStore::open(data.path(), Arc::new(SystemClock)).unwrap());
        let prompts = Arc::new(PromptService::new(Emitter::noop(), Arc::new(SystemClock)));
        let provider = ManualProvider::new(prompts.clone(), profiles.clone());
        let rig = Self {
            _data: data,
            prompts,
            profiles,
            provider,
        };
        rig.set_filters(filters);
        rig
    }

    fn set_filters(&self, names: &[&str]) {
        let filters: Vec<FilterSettings> = (0..)
            .zip(names)
            .map(|(slot, name)| FilterSettings {
                id: Uuid::now_v7(),
                name: (*name).to_owned(),
                slot,
                focus_offset_steps: 0,
                autofocus: None,
            })
            .collect();
        self.profiles
            .update_settings(self.profiles.active().id, |s| s.filters = filters)
            .unwrap();
    }

    async fn open(&self, kind: DeviceKind) -> AnyHandle {
        let descriptor = self.provider.discover(kind).await.unwrap().remove(0);
        let mut ctx = ActorCtx::new(kind, descriptor);
        ctx.poll_interval = Duration::from_millis(10);
        self.provider.open(ctx).await.unwrap()
    }

    async fn wheel(&self) -> FilterWheelHandle {
        let handle = self.open(DeviceKind::FilterWheel).await;
        let wheel = handle.as_filter_wheel().unwrap().clone();
        wheel.connect(&CancellationToken::new()).await.unwrap();
        wheel
    }

    async fn rotator(&self) -> RotatorHandle {
        let handle = self.open(DeviceKind::Rotator).await;
        let rotator = handle.as_rotator().unwrap().clone();
        rotator.connect(&CancellationToken::new()).await.unwrap();
        rotator
    }

    async fn prompt(&self) -> Prompt {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Some(prompt) = self.prompts.open().pop() {
                    return prompt;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap()
    }
}

fn select(
    wheel: &FilterWheelHandle,
    slot: u16,
    ct: &CancellationToken,
) -> tokio::task::JoinHandle<DeviceResult<u16>> {
    let (wheel, ct) = (wheel.clone(), ct.clone());
    tokio::spawn(async move { wheel.select(slot, &ct).await })
}

#[tokio::test]
async fn a_filter_change_lasts_until_the_user_confirms_it() {
    let rig = Rig::new(&["L", "Ha"]);
    let wheel = rig.wheel().await;
    let ct = CancellationToken::new();
    // Nobody knows which filter is in, so the first change always asks.
    assert_eq!(wheel.state().status.unwrap().slot, None);

    let change = select(&wheel, 1, &ct);
    let prompt = rig.prompt().await;
    assert_eq!(
        prompt.kind,
        PromptKind::ManualFilterChange {
            filter: "Ha".into()
        }
    );
    assert!(!change.is_finished());
    rig.prompts.answer(prompt.id, 0).unwrap();
    assert_eq!(change.await.unwrap().unwrap(), 1);
    let status = wheel.state().status.unwrap();
    assert_eq!(status.filter_name.as_deref(), Some("Ha"));

    // The filter is in already: no question.
    assert_eq!(wheel.select(1, &ct).await.unwrap(), 1);
}

#[tokio::test]
async fn a_refused_or_cancelled_change_keeps_the_filter() {
    let rig = Rig::new(&["L", "Ha"]);
    let wheel = rig.wheel().await;
    let ct = CancellationToken::new();
    let change = select(&wheel, 0, &ct);
    rig.prompts.answer(rig.prompt().await.id, 0).unwrap();
    change.await.unwrap().unwrap();

    let change = select(&wheel, 1, &ct);
    rig.prompts.answer(rig.prompt().await.id, 1).unwrap();
    let error = change.await.unwrap().unwrap_err();
    assert_eq!(error.reason.unwrap().id, "manual-change-refused");

    let stop = CancellationToken::new();
    let change = select(&wheel, 1, &stop);
    rig.prompt().await;
    stop.cancel();
    assert_eq!(
        change.await.unwrap().unwrap_err().kind,
        ErrorKind::Cancelled
    );
    tokio::time::timeout(Duration::from_secs(10), async {
        while !rig.prompts.open().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(wheel.state().status.unwrap().slot, Some(0));
}

#[tokio::test]
async fn a_filter_added_later_needs_no_reconnect() {
    let rig = Rig::new(&[]);
    let wheel = rig.wheel().await;
    assert_eq!(wheel.state().capabilities.unwrap().names, ["Filter 1"]);
    let ct = CancellationToken::new();
    assert!(wheel.select(2, &ct).await.is_err());
    rig.set_filters(&["L", "Ha", "OIII"]);
    let change = select(&wheel, 2, &ct);
    rig.prompts.answer(rig.prompt().await.id, 0).unwrap();
    assert_eq!(change.await.unwrap().unwrap(), 2);
}

#[tokio::test]
async fn the_rotator_asks_for_the_shorter_way() {
    let rig = Rig::new(&[]);
    let rotator = rig.rotator().await;
    let ct = CancellationToken::new();
    rotator.sync(10.0).await.unwrap();
    for (reversed, expected) in [(false, -20.0), (true, 20.0)] {
        rotator.set_reverse(reversed).await.unwrap();
        rotator.sync(10.0).await.unwrap();
        let turn = {
            let (rotator, ct) = (rotator.clone(), ct.clone());
            tokio::spawn(async move { rotator.move_to(350.0, &ct).await })
        };
        let prompt = rig.prompt().await;
        assert_eq!(
            prompt.kind,
            PromptKind::ManualRotator {
                target_deg: 350.0,
                turn_deg: expected
            }
        );
        rig.prompts.answer(prompt.id, 0).unwrap();
        turn.await.unwrap().unwrap();
        let status = rotator.state().status.unwrap();
        assert!((status.position_deg - 350.0).abs() < 1e-9);
        assert!(!status.moving);
    }
}

#[tokio::test]
async fn stopping_the_rotator_closes_the_prompt() {
    let rig = Rig::new(&[]);
    let rotator = rig.rotator().await;
    let turn = {
        let rotator = rotator.clone();
        tokio::spawn(async move { rotator.move_to(90.0, &CancellationToken::new()).await })
    };
    rig.prompt().await;
    rotator.halt().await.unwrap();
    assert_eq!(turn.await.unwrap().unwrap_err().kind, ErrorKind::Cancelled);
    let status = rotator.state().status.unwrap();
    assert!(status.position_deg.abs() < 1e-9);
}
