// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use jiff::Timestamp;
use tempfile::TempDir;
use uuid::Uuid;

use super::*;
use crate::ledger::tests::entry;
use crate::ledger::{Grade, GradeReason};
use crate::model::tests::sample_project;

async fn open(dir: &TempDir) -> ProjectStore {
    ProjectStore::open(dir.path().to_path_buf()).await.unwrap()
}

fn files(dir: &TempDir, sub: &str) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir.path().join(sub))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn store_round_trip_survives_reopen() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let first = store.create(sample_project("one")).await.unwrap();
    let second = store.create(sample_project("two")).await.unwrap();
    assert_eq!((first.project.rank, second.project.rank), (0, 1));
    drop(store);
    let store = open(&dir).await;
    let listed = store.list();
    assert_eq!(listed, vec![first.clone(), second]);
    assert_eq!(store.get(first.project.id), Some(first));
    assert_eq!(store.unreadable().len(), 0);
}

#[tokio::test]
async fn invalid_project_is_refused_with_pointers() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let mut project = sample_project("x");
    project.name.clear();
    match store.create(project).await {
        Err(StoreError::Invalid(v)) => assert_eq!(v[0].pointer, "/name"),
        other => panic!("{other:?}"),
    }
    assert_eq!(store.list().len(), 0);
}

#[tokio::test]
async fn replace_with_stale_revision_is_changed() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let created = store.create(sample_project("one")).await.unwrap();
    let mut edited = created.project.clone();
    edited.name = "renamed".into();
    let replaced = store
        .replace(edited.id, Some(&created.revision), edited.clone())
        .await
        .unwrap();
    assert_ne!(replaced.revision, created.revision);
    let mut again = edited;
    again.name = "third".into();
    let stale = store
        .replace(again.id, Some(&created.revision), again.clone())
        .await;
    assert!(matches!(stale, Err(StoreError::Changed)));
    assert!(store.replace(again.id, Some("*"), again).await.is_ok());
    assert!(matches!(
        store
            .replace(Uuid::new_v4(), None, sample_project("n"))
            .await,
        Err(StoreError::NotFound)
    ));
}

#[tokio::test]
async fn set_order_requires_a_permutation() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let a = store.create(sample_project("a")).await.unwrap().project.id;
    let b = store.create(sample_project("b")).await.unwrap().project.id;
    let c = store.create(sample_project("c")).await.unwrap().project.id;
    assert!(matches!(
        store.set_order(&[a, b]).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store.set_order(&[a, a, b]).await,
        Err(StoreError::Invalid(_))
    ));
    assert!(matches!(
        store.set_order(&[a, b, Uuid::new_v4()]).await,
        Err(StoreError::Invalid(_))
    ));
    let revision = store.get(b).unwrap().revision;
    store.set_order(&[c, a, b]).await.unwrap();
    let order: Vec<_> = store.list().iter().map(|s| s.project.id).collect();
    assert_eq!(order, vec![c, a, b]);
    // A rank change does not change the revision.
    assert_eq!(store.get(b).unwrap().revision, revision);
    drop(store);
    let order: Vec<_> = open(&dir)
        .await
        .list()
        .iter()
        .map(|s| s.project.id)
        .collect();
    assert_eq!(order, vec![c, a, b]);
}

#[tokio::test]
async fn delete_removes_the_ledger() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let a = store.create(sample_project("a")).await.unwrap();
    let b = store.create(sample_project("b")).await.unwrap();
    store
        .append(
            a.project.id,
            LedgerLine::Booked(entry(&a.project, Grade::Accepted)),
        )
        .await
        .unwrap();
    assert_eq!(files(&dir, "ledger").len(), 1);
    assert!(matches!(
        store.delete(a.project.id, Some("bogus")).await,
        Err(StoreError::Changed)
    ));
    store.delete(a.project.id, Some(&a.revision)).await.unwrap();
    assert_eq!(files(&dir, "ledger").len(), 0);
    assert_eq!(files(&dir, "projects").len(), 1);
    assert!(store.get(a.project.id).is_none() && store.ledger(a.project.id).is_none());
    assert_eq!(store.get(b.project.id).unwrap().project.rank, 0);
    assert!(matches!(
        store.delete(a.project.id, None).await,
        Err(StoreError::NotFound)
    ));
}

#[tokio::test]
async fn unreadable_file_does_not_hide_others() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let good = store.create(sample_project("good")).await.unwrap();
    drop(store);
    let bad = dir
        .path()
        .join("projects")
        .join(format!("{}.json", Uuid::new_v4()));
    fs::write(&bad, "{ not json").unwrap();
    let store = open(&dir).await;
    assert_eq!(store.list(), vec![good]);
    assert_eq!(store.unreadable().len(), 1);
    assert_eq!(store.unreadable()[0].path, bad);
}

#[tokio::test]
async fn duplicate_image_is_ignored() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let p = store.create(sample_project("a")).await.unwrap().project;
    let frame = entry(&p, Grade::Accepted);
    for _ in 0..3 {
        store
            .append(p.id, LedgerLine::Booked(frame.clone()))
            .await
            .unwrap();
    }
    assert_eq!(store.ledger(p.id).unwrap().frames().len(), 1);
    let text =
        fs::read_to_string(dir.path().join("ledger").join(format!("{}.jsonl", p.id))).unwrap();
    assert_eq!(text.lines().count(), 1);
    assert!(matches!(
        store
            .append(Uuid::new_v4(), LedgerLine::Booked(frame))
            .await,
        Err(StoreError::NotFound)
    ));
}

#[tokio::test]
async fn ledger_replay_equals_live_state() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let p = store.create(sample_project("a")).await.unwrap().project;
    let mut ids = Vec::new();
    for _ in 0..4 {
        let frame = entry(&p, Grade::Pending);
        ids.push(frame.image_id);
        store.append(p.id, LedgerLine::Booked(frame)).await.unwrap();
    }
    store
        .append(
            p.id,
            LedgerLine::Graded {
                image_id: ids[1],
                grade: Grade::Rejected {
                    reasons: vec![GradeReason::Manual],
                },
                manual: true,
            },
        )
        .await
        .unwrap();
    store
        .append(
            p.id,
            LedgerLine::Cadence {
                target_id: p.targets[0].id,
                goal_id: p.targets[0].goals[0].id,
                position: 3,
            },
        )
        .await
        .unwrap();
    let live = store.ledger(p.id).unwrap();
    drop(store);
    let replayed = open(&dir).await.ledger(p.id).unwrap();
    assert_eq!(replayed.frames(), live.frames());
    assert_eq!(
        replayed.cadence(p.targets[0].id),
        Some((p.targets[0].goals[0].id, 3))
    );
    assert_eq!(replayed.pending(p.targets[0].goals[0].id).len(), 3);
}

#[tokio::test]
async fn torn_last_line_is_ignored() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let p = store.create(sample_project("a")).await.unwrap().project;
    store
        .append(p.id, LedgerLine::Booked(entry(&p, Grade::Accepted)))
        .await
        .unwrap();
    drop(store);
    let path = dir.path().join("ledger").join(format!("{}.jsonl", p.id));
    let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
    file.write_all(br#"{"type":"booked","imageId":"abc"#)
        .unwrap();
    drop(file);
    let store = open(&dir).await;
    assert_eq!(store.ledger(p.id).unwrap().frames().len(), 1);
    // The torn bytes are gone, so the next append starts on a fresh line.
    store
        .append(p.id, LedgerLine::Booked(entry(&p, Grade::Accepted)))
        .await
        .unwrap();
    drop(store);
    assert_eq!(open(&dir).await.ledger(p.id).unwrap().frames().len(), 2);
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .lines()
            .all(|l| l.starts_with('{') && l.ends_with('}'))
    );
}

#[tokio::test]
async fn compaction_keeps_state() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let p = store.create(sample_project("a")).await.unwrap().project;
    let frame = entry(&p, Grade::Pending);
    let id = frame.image_id;
    store.append(p.id, LedgerLine::Booked(frame)).await.unwrap();
    for i in 0..6 {
        let grade = if i % 2 == 0 {
            Grade::Accepted
        } else {
            Grade::Pending
        };
        store
            .append(
                p.id,
                LedgerLine::Graded {
                    image_id: id,
                    grade,
                    manual: false,
                },
            )
            .await
            .unwrap();
    }
    let path = dir.path().join("ledger").join(format!("{}.jsonl", p.id));
    let lines = fs::read_to_string(&path).unwrap().lines().count();
    assert!(lines < 7, "ledger was not compacted ({lines} lines)");
    let live = store.ledger(p.id).unwrap();
    assert_eq!(live.frame(id).unwrap().grade, Grade::Pending);
    drop(store);
    let replayed = open(&dir).await.ledger(p.id).unwrap();
    assert_eq!(replayed.frames(), live.frames());
}

#[tokio::test]
async fn cadence_pointer_survives_reopen() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let p = store.create(sample_project("a")).await.unwrap().project;
    let (target, goal) = (p.targets[0].id, p.targets[0].goals[0].id);
    for position in [1, 2] {
        store
            .append(
                p.id,
                LedgerLine::Cadence {
                    target_id: target,
                    goal_id: goal,
                    position,
                },
            )
            .await
            .unwrap();
    }
    drop(store);
    assert_eq!(
        open(&dir).await.ledger(p.id).unwrap().cadence(target),
        Some((goal, 2))
    );
}

#[tokio::test]
async fn removed_goal_ids_are_ignored_on_replay() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let p = store.create(sample_project("a")).await.unwrap().project;
    let mut stray = entry(&p, Grade::Accepted);
    stray.goal_id = Uuid::new_v4();
    stray.captured_at = Timestamp::now();
    store.append(p.id, LedgerLine::Booked(stray)).await.unwrap();
    store
        .append(p.id, LedgerLine::Booked(entry(&p, Grade::Accepted)))
        .await
        .unwrap();
    drop(store);
    let store = open(&dir).await;
    let stored = store.get(p.id).unwrap().project;
    let progress = store.ledger(p.id).unwrap().progress(&stored, 125);
    assert_eq!(progress[0].goals[0].acquired, 1);
}

#[tokio::test]
async fn no_temp_files_remain() {
    let dir = TempDir::new().unwrap();
    let store = open(&dir).await;
    let a = store.create(sample_project("a")).await.unwrap();
    let b = store.create(sample_project("b")).await.unwrap();
    store
        .set_order(&[b.project.id, a.project.id])
        .await
        .unwrap();
    let frame = entry(&a.project, Grade::Pending);
    let id = frame.image_id;
    store
        .append(a.project.id, LedgerLine::Booked(frame))
        .await
        .unwrap();
    for _ in 0..6 {
        store
            .append(
                a.project.id,
                LedgerLine::Graded {
                    image_id: id,
                    grade: Grade::Accepted,
                    manual: false,
                },
            )
            .await
            .unwrap();
    }
    store.delete(b.project.id, None).await.unwrap();
    for sub in ["projects", "ledger"] {
        assert!(
            files(&dir, sub)
                .iter()
                .all(|n| !n.contains(".part") && !n.contains(".tmp")),
            "{sub}: {:?}",
            files(&dir, sub)
        );
    }
}
