// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Calibration of the camera/mount axes (port of `NINA.GuideEngine/Calibration`).
//!
//! File mapping: `calibration_data` = `CalibrationData.cs`, `calibration_process` =
//! `CalibrationProcess.cs`, `step_calculator` = `CalibrationStepCalculator.cs`, `sanity_checker` =
//! `CalibrationSanityChecker.cs`, `adjuster` = `CalibrationAdjuster.cs`, `store` =
//! `CalibrationStore.cs`, the others by name.

pub mod adjuster;
pub mod calibration_data;
pub mod calibration_process;
pub mod dec_flip_verifier;
pub mod dec_play_probe;
pub mod mount_transform;
pub mod sanity_checker;
pub mod step_calculator;
pub mod store;

pub use adjuster::RotatorGuideCamera;
pub use calibration_data::{CalibrationData, CalibrationPoint, DecTakeUpPoint, GuideParity};
pub use calibration_process::CalibrationSettings;
pub use sanity_checker::CalibrationIssueType;
