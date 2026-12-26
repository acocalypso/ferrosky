// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Internal guider host adapter (ARCHITECTURE §10.3). Port of `reference/pins/NINA.Equipment/Equipment/MyGuider/Internal/*`.

pub mod advanced;
pub mod coach_mapping;
pub mod dark_library_files;
pub mod guide_camera_source;
pub mod guide_log_files;
pub mod guiding_coach_host;
pub mod incident_archive;
pub mod incident_mapping;
pub mod internal_guider;
pub mod mount_adapters;
pub mod options;
pub mod store_file;
