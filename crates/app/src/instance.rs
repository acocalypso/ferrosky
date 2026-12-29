// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Named daemon instances: identity, port slot registry and the single-instance lock
//! (ARCHITECTURE section 15.1).

use crate::config::DEFAULT_PORT;
use crate::paths::{Roots, atomic_write};
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Process exit code for [`InstanceError::AlreadyRunning`] (`EX_TEMPFAIL`).
pub const EXIT_ALREADY_RUNNING: i32 = 75;

/// Name of the implicit instance.
pub const DEFAULT_INSTANCE: &str = "default";

/// How long [`acquire`] waits for a lock that another process holds only briefly.
const ACQUIRE_RETRY: Duration = Duration::from_millis(500);

/// Exclusive advisory lock on `<runtime>/instance.lock`; released by the OS on exit or crash.
#[derive(Debug)]
struct InstanceLock {
    _file: File,
    pid_path: std::path::PathBuf,
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        // Remove our PID record before the OS releases the lock, so a probe never sees a
        // stale PID that the system could hand to another process.
        if read_pid(&self.pid_path) == Some(std::process::id()) {
            let _ = std::fs::remove_file(&self.pid_path);
        }
    }
}

/// A running instance's identity. Dropping it releases the lock.
#[derive(Debug)]
pub struct Instance {
    /// Instance name (`[a-z0-9-]{1,32}`).
    pub name: String,
    /// Persistent instance id (`UUIDv7`).
    pub id: Uuid,
    /// API port (explicit, or `7420 + slot`).
    pub port: u16,
    _lock: InstanceLock,
}

/// Failure to acquire an instance.
#[derive(Debug, thiserror::Error)]
pub enum InstanceError {
    /// The name does not match `[a-z0-9-]{1,32}`.
    #[error("invalid instance name: {0}")]
    InvalidName(String),
    /// Another process holds the lock (exit code 75).
    #[error("instance already running{}", .pid.map_or_else(String::new, |p| format!(" (pid {p})")))]
    AlreadyRunning {
        /// PID recorded by the holder, when readable.
        pid: Option<u32>,
    },
    /// Filesystem failure.
    #[error("instance i/o error: {0}")]
    Io(#[from] io::Error),
}

/// Check `[a-z0-9-]{1,32}`.
pub fn validate_name(name: &str) -> Result<(), String> {
    let ok = (1..=32).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(format!("'{name}' must match [a-z0-9-]{{1,32}}"))
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Registry {
    #[serde(default)]
    instances: BTreeMap<String, u16>,
}

fn read_registry(roots: &Roots) -> io::Result<Registry> {
    match std::fs::read_to_string(roots.registry_file()) {
        Ok(t) => toml::from_str(&t).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Registry::default()),
        Err(e) => Err(e),
    }
}

/// Name the path in an error of the file system.
fn at<T>(path: &Path, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))
}

/// Find or assign the slot of `name` under the registry file lock. `default` is always slot 0.
fn slot_for(name: &str, roots: &Roots) -> io::Result<u16> {
    at(&roots.config, std::fs::create_dir_all(&roots.config))?;
    let lock_path = roots.config.join("instances.lock");
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path);
    let lock = at(&lock_path, lock)?;
    lock.lock()?;
    let mut reg = read_registry(roots)?;
    reg.instances
        .entry(DEFAULT_INSTANCE.to_owned())
        .or_insert(0);
    if let Some(&s) = reg.instances.get(name) {
        return Ok(s);
    }
    let used: Vec<u16> = reg.instances.values().copied().collect();
    let slot = (1u16..=u16::MAX)
        .find(|s| !used.contains(s))
        .unwrap_or(u16::MAX);
    reg.instances.insert(name.to_owned(), slot);
    let text = toml::to_string_pretty(&reg).map_err(io::Error::other)?;
    atomic_write(&roots.registry_file(), text.as_bytes())?;
    drop(lock);
    Ok(slot)
}

/// The slot of `name`; a new name gets the next free one.
pub(crate) fn reserve(name: &str, roots: &Roots) -> io::Result<u16> {
    slot_for(name, roots)
}

/// Every instance that ever ran below `roots`, with its standard port.
pub(crate) fn registered(roots: &Roots) -> io::Result<Vec<(String, u16)>> {
    let registry = read_registry(roots)?;
    Ok(registry
        .instances
        .into_iter()
        .map(|(name, slot)| (name, port_of_slot(slot)))
        .collect())
}

fn port_of_slot(slot: u16) -> u16 {
    DEFAULT_PORT.saturating_add(slot)
}

/// Port registered for `name` (for the CLI). `default` is always known.
#[must_use]
pub fn port_for(name: &str, roots: &Roots) -> Option<u16> {
    let reg = read_registry(roots).ok()?;
    match reg.instances.get(name) {
        Some(&s) => Some(port_of_slot(s)),
        None if name == DEFAULT_INSTANCE => Some(DEFAULT_PORT),
        None => None,
    }
}

fn read_pid(path: &std::path::Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// PID of the running instance, from its PID record and a liveness check.
///
/// The probe never takes the instance lock, so it cannot make a starting daemon fail its
/// own [`acquire`]. A record whose process is gone, or whose PID now belongs to a process
/// that started after the record was written, is ignored.
pub fn running_pid(runtime: &std::path::Path) -> io::Result<Option<u32>> {
    let path = runtime.join("instance.pid");
    let written = match std::fs::metadata(&path) {
        Ok(metadata) => metadata.modified()?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(pid) = read_pid(&path) else {
        return Ok(None);
    };
    let written = written
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    Ok(process_started(pid)
        .is_some_and(|started| started_before(started, written))
        .then_some(pid))
}

/// Process start time in seconds since the Unix epoch, if the process exists.
fn process_started(pid: u32) -> Option<u64> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let pid = Pid::from_u32(pid);
    let mut system = System::new().ok()?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing(),
    );
    system.process(pid).map(sysinfo::Process::start_time)
}

/// A live owner started before it wrote its record (with slack for coarse timestamps).
fn started_before(started: u64, written: u64) -> bool {
    started <= written.saturating_add(2)
}

fn load_or_create_id(path: &std::path::Path) -> io::Result<Uuid> {
    if let Some(id) = std::fs::read_to_string(path)
        .ok()
        .and_then(|t| Uuid::parse_str(t.trim()).ok())
    {
        return Ok(id);
    }
    let id = Uuid::now_v7();
    atomic_write(path, id.to_string().as_bytes())?;
    Ok(id)
}

/// Take the instance lock, load or create its id and resolve its port.
///
/// The port is `explicit_port` when given, else `7420 + slot` from `<config-root>/instances.toml`.
pub fn acquire(
    name: &str,
    roots: &Roots,
    explicit_port: Option<u16>,
) -> Result<Instance, InstanceError> {
    validate_name(name).map_err(InstanceError::InvalidName)?;
    let paths = roots.paths(name);
    at(&paths.runtime, std::fs::create_dir_all(&paths.runtime))?;
    at(&paths.data, std::fs::create_dir_all(&paths.data))?;
    let lock_path = paths.runtime.join("instance.lock");
    let lock_file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path);
    let lock_file = at(&lock_path, lock_file)?;
    let pid_path = paths.runtime.join("instance.pid");
    // Another process may hold the lock for a moment (an older probe, or a daemon that is
    // just exiting). Retry briefly before reporting a running instance.
    let deadline = Instant::now() + ACQUIRE_RETRY;
    loop {
        match lock_file.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(TryLockError::WouldBlock) => {
                return Err(InstanceError::AlreadyRunning {
                    pid: read_pid(&pid_path),
                });
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    std::fs::write(&pid_path, std::process::id().to_string())?;
    let id = load_or_create_id(&paths.data.join("instance-id"))?;
    let slot = slot_for(name, roots)?;
    Ok(Instance {
        name: name.to_owned(),
        id,
        port: explicit_port.unwrap_or_else(|| port_of_slot(slot)),
        _lock: InstanceLock {
            _file: lock_file,
            pid_path,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots(d: &tempfile::TempDir) -> Roots {
        Roots::under(d.path())
    }

    #[test]
    fn name_validation() {
        for ok in ["default", "rig-2", "a", &"x".repeat(32)] {
            assert!(validate_name(ok).is_ok(), "{ok}");
        }
        for bad in ["", "Rig", "a_b", "a b", "../x", &"x".repeat(33)] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
        let d = tempfile::tempdir().unwrap();
        assert!(matches!(
            acquire("Bad", &roots(&d), None),
            Err(InstanceError::InvalidName(_))
        ));
    }

    #[test]
    fn slots_are_stable_across_restarts() {
        let d = tempfile::tempdir().unwrap();
        let r = roots(&d);
        let a = acquire("default", &r, None).unwrap();
        assert_eq!(a.port, 7420);
        let b = acquire("rig2", &r, None).unwrap();
        assert_eq!(b.port, 7421);
        let (aid, bid) = (a.id, b.id);
        assert_ne!(aid, bid);
        drop((a, b));
        // Reverse start order after a "restart": same ports and ids.
        let b = acquire("rig2", &r, None).unwrap();
        let a = acquire("default", &r, None).unwrap();
        assert_eq!((a.port, a.id), (7420, aid));
        assert_eq!((b.port, b.id), (7421, bid));
        assert_eq!(port_for("rig2", &r), Some(7421));
        assert_eq!(port_for("default", &r), Some(7420));
        assert_eq!(port_for("nope", &r), None);
    }

    #[test]
    fn non_default_first_still_leaves_default_slot_zero() {
        let d = tempfile::tempdir().unwrap();
        let r = roots(&d);
        let x = acquire("first", &r, None).unwrap();
        assert_eq!(x.port, 7421);
        let def = acquire("default", &r, None).unwrap();
        assert_eq!(def.port, 7420);
    }

    #[test]
    fn explicit_port_wins() {
        let d = tempfile::tempdir().unwrap();
        let i = acquire("a", &roots(&d), Some(9000)).unwrap();
        assert_eq!(i.port, 9000);
    }

    #[test]
    fn concurrent_acquire_gets_distinct_slots_and_dirs() {
        let d = tempfile::tempdir().unwrap();
        let r = roots(&d);
        let handles: Vec<_> = ["alpha", "beta", "gamma", "delta"]
            .into_iter()
            .map(|n| {
                let r = r.clone();
                std::thread::spawn(move || acquire(n, &r, None).unwrap())
            })
            .collect();
        let insts: Vec<Instance> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let mut ports: Vec<u16> = insts.iter().map(|i| i.port).collect();
        ports.sort_unstable();
        ports.dedup();
        assert_eq!(ports.len(), 4);
        let mut dirs: Vec<_> = insts.iter().map(|i| r.paths(&i.name).data).collect();
        dirs.sort();
        dirs.dedup();
        assert_eq!(dirs.len(), 4);
    }

    #[test]
    fn second_acquire_of_same_name_fails_and_release_allows_retry() {
        let d = tempfile::tempdir().unwrap();
        let r = roots(&d);
        let first = acquire("default", &r, None).unwrap();
        match acquire("default", &r, None) {
            Err(InstanceError::AlreadyRunning { pid }) => {
                assert_eq!(pid, Some(std::process::id()));
            }
            other => panic!("expected AlreadyRunning, got {other:?}"),
        }
        // A different instance coexists.
        let other = acquire("rig2", &r, None).unwrap();
        assert_ne!(first.port, other.port);
        drop(first);
        assert!(acquire("default", &r, None).is_ok());
    }

    #[test]
    fn probe_does_not_lock_and_acquire_waits_for_a_brief_holder() {
        let d = tempfile::tempdir().unwrap();
        let r = roots(&d);
        let runtime = r.paths("rig").runtime;
        assert_eq!(running_pid(&runtime).unwrap(), None);
        let held = acquire("rig", &r, None).unwrap();
        assert_eq!(running_pid(&runtime).unwrap(), Some(std::process::id()));
        drop(held);
        assert_eq!(
            running_pid(&runtime).unwrap(),
            None,
            "record removed on exit"
        );

        // A stale record of a process that no longer exists is ignored.
        std::fs::write(runtime.join("instance.pid"), u32::MAX.to_string()).unwrap();
        assert_eq!(running_pid(&runtime).unwrap(), None);
        // A reused PID that started after the record was written is ignored.
        assert!(started_before(100, 100));
        assert!(started_before(102, 100));
        assert!(!started_before(103, 100));

        // A probe or exiting daemon that holds the lock briefly does not fail acquire.
        let lock = OpenOptions::new()
            .write(true)
            .open(runtime.join("instance.lock"))
            .unwrap();
        lock.lock().unwrap();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            drop(lock);
        });
        let started = Instant::now();
        let instance = acquire("rig", &r, None).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(100));
        releaser.join().unwrap();
        drop(instance);
    }
}
