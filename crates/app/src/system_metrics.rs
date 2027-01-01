// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Lightweight process and host metrics.

use std::{path::Path, time::Instant};

use ferrosky_imaging::{FolderSource, PictureFolder};
use ferrosky_proto::platform::ImageFolderSource;

use ferrosky_proto::{
    Timestamp,
    platform::{
        DiskMetricsDto, HardwareMetricsDto, ImageStorageDto, SystemMetricsDto,
        TemperatureMetricsDto,
    },
};
use sysinfo::{
    Components, DiskRefreshKind, Disks, MemoryRefreshKind, Pid, ProcessRefreshKind,
    ProcessesToUpdate, System,
};

/// Whether system metrics have a platform implementation.
pub const SUPPORTED: bool = cfg!(any(
    windows,
    target_os = "android",
    target_os = "freebsd",
    target_os = "ios",
    target_os = "linux",
    target_os = "macos",
    target_os = "netbsd",
));

/// Create a stateful system probe. The operating system is queried when the probe is called.
pub(crate) fn sampler() -> impl FnMut() -> SystemMetricsDto {
    let mut state = None;
    move || {
        if state.is_none() {
            let Ok(system) = System::new() else {
                return SystemMetricsDto::default();
            };
            state = Some(MetricsSampler {
                system,
                pid: Pid::from_u32(std::process::id()),
                last_process_sample: None,
                last_cpu_sample: None,
            });
        }
        state
            .as_mut()
            .map_or_else(SystemMetricsDto::default, MetricsSampler::sample)
    }
}

struct MetricsSampler {
    system: System,
    pid: Pid,
    last_process_sample: Option<Instant>,
    last_cpu_sample: Option<Instant>,
}

impl MetricsSampler {
    fn sample(&mut self) -> SystemMetricsDto {
        let now = Instant::now();
        self.system
            .refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        let total_memory = self.system.total_memory();
        let available_memory = self.system.available_memory();
        // A load needs two samples with some time between them.
        self.system.refresh_cpu_usage();
        let host_cpu = self
            .last_cpu_sample
            .replace(now)
            .is_some_and(|last| now.duration_since(last) >= sysinfo::MINIMUM_CPU_UPDATE_INTERVAL)
            .then(|| self.system.global_cpu_usage())
            .filter(|usage| usage.is_finite() && *usage >= 0.0);
        let refreshed = self.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[self.pid]),
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        let mut dto = SystemMetricsDto {
            host_total_memory_bytes: (total_memory > 0).then_some(total_memory),
            host_available_memory_bytes: (available_memory > 0 && available_memory <= total_memory)
                .then_some(available_memory),
            host_cpu_percent: host_cpu,
            ..SystemMetricsDto::default()
        };
        if let Some(process) = self.system.process(self.pid).filter(|_| refreshed > 0) {
            let cpu_ready = self.last_process_sample.is_some_and(|last| {
                now.duration_since(last) >= sysinfo::MINIMUM_CPU_UPDATE_INTERVAL
            });
            let usage = process.cpu_usage();
            dto.process_cpu_percent =
                (cpu_ready && usage.is_finite() && usage >= 0.0).then_some(usage);
            let resident = process.memory();
            dto.process_resident_memory_bytes = (resident > 0).then_some(resident);
            self.last_process_sample = Some(now);
        } else {
            self.last_process_sample = None;
        }
        if dto.host_total_memory_bytes.is_some()
            || dto.process_resident_memory_bytes.is_some()
            || dto.process_cpu_percent.is_some()
        {
            dto.sampled_at = Some(Timestamp(jiff::Timestamp::now()));
        }
        dto
    }
}

pub(crate) fn sample_hardware() -> Option<HardwareMetricsDto> {
    let disks = Disks::new_with_refreshed_list_specifics(DiskRefreshKind::nothing().with_storage())
        .map_or_else(
            |_| Vec::new(),
            |disks| {
                disks
                    .iter()
                    .filter_map(|disk| {
                        disk_reading(
                            disk.mount_point(),
                            disk.total_space(),
                            disk.available_space(),
                        )
                    })
                    .collect()
            },
        );
    let temperatures = Components::new_with_refreshed_list().map_or_else(
        |_| Vec::new(),
        |components| {
            components
                .iter()
                .filter_map(|component| {
                    temperature_reading(component.label(), component.temperature())
                })
                .collect()
        },
    );
    hardware_sample(Timestamp(jiff::Timestamp::now()), disks, temperatures)
}

fn disk_reading(mount: &Path, total: u64, available: u64) -> Option<DiskMetricsDto> {
    (total > 0 && available <= total).then(|| DiskMetricsDto {
        mount_point: mount.to_string_lossy().into_owned(),
        total_bytes: total,
        available_bytes: available,
    })
}

/// The volume of `directory`: the one with the longest matching mount point. A folder on a volume
/// without readings, such as a network share, gives `None`. Never touches the disk.
pub(crate) fn storage_of(
    folder: &PictureFolder,
    hardware: Option<&HardwareMetricsDto>,
) -> Option<ImageStorageDto> {
    let folded = |path: &Path| {
        let text = path.to_string_lossy();
        // Windows ignores the case of paths and writes long ones with a prefix.
        if cfg!(windows) {
            Path::new(&text.trim_start_matches(r"\\?\").to_lowercase()).to_path_buf()
        } else {
            path.to_path_buf()
        }
    };
    let wanted = folded(&folder.path);
    hardware?
        .disks
        .as_ref()?
        .iter()
        .filter(|disk| wanted.starts_with(folded(Path::new(&disk.mount_point))))
        .max_by_key(|disk| disk.mount_point.len())
        .map(|disk| ImageStorageDto {
            directory: folder.path.to_string_lossy().into_owned(),
            source: match folder.source {
                FolderSource::Profile => ImageFolderSource::Profile,
                FolderSource::Drive => ImageFolderSource::Drive,
                FolderSource::Default => ImageFolderSource::Default,
            },
            missing: folder
                .missing
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            total_bytes: disk.total_bytes,
            available_bytes: disk.available_bytes,
        })
}

fn temperature_reading(label: &str, value: Option<f32>) -> Option<TemperatureMetricsDto> {
    let temperature_c = value.filter(|v| v.is_finite())?;
    Some(TemperatureMetricsDto {
        label: label.to_owned(),
        temperature_c,
    })
}

fn hardware_sample(
    sampled_at: Timestamp,
    mut disks: Vec<DiskMetricsDto>,
    mut temperatures: Vec<TemperatureMetricsDto>,
) -> Option<HardwareMetricsDto> {
    if disks.is_empty() && temperatures.is_empty() {
        return None;
    }
    disks.sort_unstable_by(|a, b| a.mount_point.cmp(&b.mount_point));
    temperatures.sort_unstable_by(|a, b| a.label.cmp(&b.label));
    Some(HardwareMetricsDto {
        sampled_at,
        disks: (!disks.is_empty()).then_some(disks),
        temperatures: (!temperatures.is_empty()).then_some(temperatures),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, to_value};

    const SAMPLE_TIME: Timestamp = Timestamp(jiff::Timestamp::UNIX_EPOCH);

    #[test]
    fn image_storage_is_the_volume_of_the_folder() {
        let disk = |mount: &str, free| disk_reading(Path::new(mount), 1000, free).unwrap();
        let (mounts, folder, share) = if cfg!(windows) {
            (["C:\\", "H:\\"], r"\\?\h:\Astro\Images", r"\\nas\images")
        } else {
            (["/", "/mnt/images"], "/mnt/images/m31", "images")
        };
        let hardware = hardware_sample(
            SAMPLE_TIME,
            vec![disk(mounts[0], 1), disk(mounts[1], 2)],
            Vec::new(),
        );
        let at = |path: &str| PictureFolder {
            path: path.into(),
            source: FolderSource::Default,
            missing: None,
        };
        let found = storage_of(&at(folder), hardware.as_ref()).unwrap();
        assert_eq!(
            (found.directory.as_str(), found.available_bytes),
            (folder, 2)
        );
        assert!(storage_of(&at(share), hardware.as_ref()).is_none());
        assert!(storage_of(&at(folder), None).is_none());
    }

    #[test]
    fn omits_unavailable_disks_and_temperatures() {
        let unavailable_disk = disk_reading(Path::new("/data"), 0, 0);
        let invalid_disk = disk_reading(Path::new("/data"), 10, 11);
        let no_sensor = temperature_reading("CPU", None);
        let invalid_sensor = temperature_reading("CPU", Some(f32::NAN));
        assert!(unavailable_disk.is_none());
        assert!(invalid_disk.is_none());
        assert!(no_sensor.is_none());
        assert!(invalid_sensor.is_none());
        assert!(hardware_sample(SAMPLE_TIME, Vec::new(), Vec::new()).is_none());
    }

    #[test]
    fn preserves_reported_zero_bytes_and_zero_celsius() {
        let full_disk = disk_reading(Path::new("/images"), 100, 0).unwrap();
        let disk_only = hardware_sample(SAMPLE_TIME, vec![full_disk.clone()], Vec::new()).unwrap();
        let disk_json = to_value(disk_only).unwrap();
        assert_eq!(disk_json["disks"][0]["availableBytes"], 0);
        assert!(disk_json.get("temperatures").is_none());

        let sensor = temperature_reading("Ambient", Some(0.0)).unwrap();
        let both = hardware_sample(SAMPLE_TIME, vec![full_disk], vec![sensor]).unwrap();
        assert_eq!(
            to_value(both).unwrap()["temperatures"][0]["temperatureC"],
            json!(0.0)
        );
    }
}
