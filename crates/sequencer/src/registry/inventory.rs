// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Native names for the exported N.I.N.A. sequence types in the local reference inventory.

use super::ItemCategory;

// Type names refer to N.I.N.A. 2c3624aad9d5dc55b95f347b63eb38b009d4e2f5.
// This table maps identifiers only. Each feature's runtime behavior is independent.
type Row = (&'static str, &'static str, &'static str);

#[rustfmt::skip]
const CONTAINERS: &[Row] = &[
    ("Container.ConditionalContainer", "container.conditional", "Conditional"),
    ("Container.DeepSkyObjectContainer", "container.deepSkyObject", "Deep-sky target"),
    ("Container.EndAreaContainer", "container.endArea", "Sequence end"),
    ("Container.LinkedTemplateContainer", "container.linkedTemplate", "Linked template"),
    ("Container.ParallelContainer", "container.parallel", "Parallel"),
    ("Container.SequenceRootContainer", "container.root", "Sequence"),
    ("Container.SequentialContainer", "container.sequential", "Sequential"),
    ("Container.StartAreaContainer", "container.startArea", "Sequence start"),
    ("Container.TargetAreaContainer", "container.targetArea", "Targets"),
];

#[rustfmt::skip]
const INSTRUCTIONS: &[Row] = &[
    ("SequenceItem.Autofocus.RunAutofocus", "autofocus.runAutofocus", "Run autofocus"),
    ("SequenceItem.Camera.CoolCamera", "camera.coolCamera", "Cool camera"),
    ("SequenceItem.Camera.DewHeater", "camera.dewHeater", "Set camera dew heater"),
    ("SequenceItem.Camera.SetReadoutMode", "camera.setReadoutMode", "Set readout mode"),
    ("SequenceItem.Camera.SetUSBLimit", "camera.setUsbLimit", "Set camera USB limit"),
    ("SequenceItem.Camera.WarmCamera", "camera.warmCamera", "Warm camera"),
    ("SequenceItem.Dome.CloseDomeShutter", "dome.closeDomeShutter", "Close dome shutter"),
    ("SequenceItem.Dome.DisableDomeSynchronization", "dome.disableDomeSynchronization", "Disable dome synchronization"),
    ("SequenceItem.Dome.EnableDomeSynchronization", "dome.enableDomeSynchronization", "Enable dome synchronization"),
    ("SequenceItem.Dome.FindHomeDome", "dome.findHomeDome", "Find home dome"),
    ("SequenceItem.Dome.OpenDomeShutter", "dome.openDomeShutter", "Open dome shutter"),
    ("SequenceItem.Dome.ParkDome", "dome.parkDome", "Park dome"),
    ("SequenceItem.Dome.SlewDomeAzimuth", "dome.slewDomeAzimuth", "Slew dome to azimuth"),
    ("SequenceItem.Dome.SynchronizeDome", "dome.synchronizeDome", "Synchronize dome"),
    ("SequenceItem.Connect.ConnectAllEquipment", "equipment.connectAllEquipment", "Connect all equipment"),
    ("SequenceItem.Connect.ConnectEquipment", "equipment.connectEquipment", "Connect equipment"),
    ("SequenceItem.Connect.DisconnectAllEquipment", "equipment.disconnectAllEquipment", "Disconnect all equipment"),
    ("SequenceItem.Connect.DisconnectEquipment", "equipment.disconnectEquipment", "Disconnect equipment"),
    ("SequenceItem.Connect.SwitchProfile", "equipment.switchProfile", "Switch profile"),
    ("SequenceItem.FilterWheel.SwitchFilter", "filterWheel.switchFilter", "Switch filter"),
    ("SequenceItem.FlatDevice.AutoBrightnessFlat", "flatDevice.autoBrightnessFlat", "Auto brightness flat"),
    ("SequenceItem.FlatDevice.AutoExposureFlat", "flatDevice.autoExposureFlat", "Auto exposure flat"),
    ("SequenceItem.FlatDevice.CloseCover", "flatDevice.closeCover", "Close cover"),
    ("SequenceItem.FlatDevice.OpenCover", "flatDevice.openCover", "Open cover"),
    ("SequenceItem.FlatDevice.SetBrightness", "flatDevice.setBrightness", "Set brightness"),
    ("SequenceItem.FlatDevice.SkyFlat", "flatDevice.skyFlat", "Sky flat"),
    ("SequenceItem.FlatDevice.ToggleLight", "flatDevice.toggleLight", "Toggle light"),
    ("SequenceItem.FlatDevice.TrainedDarkFlatExposure", "flatDevice.trainedDarkFlatExposure", "Trained dark flat exposure"),
    ("SequenceItem.FlatDevice.TrainedFlatExposure", "flatDevice.trainedFlatExposure", "Trained flat exposure"),
    ("SequenceItem.Focuser.MoveFocuserAbsolute", "focuser.moveFocuserAbsolute", "Move focuser to position"),
    ("SequenceItem.Focuser.MoveFocuserByTemperature", "focuser.moveFocuserByTemperature", "Move focuser by temperature"),
    ("SequenceItem.Focuser.MoveFocuserRelative", "focuser.moveFocuserRelative", "Move focuser by steps"),
    ("SequenceItem.Guider.Dither", "guider.dither", "Dither"),
    ("SequenceItem.Guider.StartGuiding", "guider.start", "Start guiding"),
    ("SequenceItem.Guider.StopGuiding", "guider.stop", "Stop guiding"),
    ("SequenceItem.Imaging.SmartExposure", "imaging.smartExposure", "Smart exposure"),
    ("SequenceItem.Imaging.TakeExposure", "imaging.takeExposure", "Take exposure"),
    ("SequenceItem.Imaging.TakeManyExposures", "imaging.takeManyExposures", "Take many exposures"),
    ("SequenceItem.Imaging.TakeSubframeExposure", "imaging.takeSubframeExposure", "Take subframe exposure"),
    ("SequenceItem.Telescope.FindHome", "mount.home", "Find mount home"),
    ("SequenceItem.Telescope.ParkScope", "mount.park", "Park mount"),
    ("SequenceItem.Telescope.SlewScopeToRaDec", "mount.slew", "Slew to equatorial coordinates"),
    ("SequenceItem.Telescope.SlewScopeToAltAz", "mount.slewAltAz", "Slew to horizontal coordinates"),
    ("SequenceItem.Telescope.SetTracking", "mount.tracking", "Set mount tracking"),
    ("SequenceItem.Telescope.UnparkScope", "mount.unpark", "Unpark mount"),
    ("SequenceItem.Platesolving.Center", "plateSolve.center", "Center"),
    ("SequenceItem.Platesolving.CenterAndRotate", "plateSolve.centerAndRotate", "Center and rotate"),
    ("SequenceItem.Platesolving.SolveAndRotate", "plateSolve.solveAndRotate", "Solve and rotate"),
    ("SequenceItem.Platesolving.SolveAndSync", "plateSolve.solveAndSync", "Solve and sync"),
    ("SequenceItem.Rotator.MoveRotatorMechanical", "rotator.moveRotatorMechanical", "Move rotator mechanical"),
    ("SequenceItem.SafetyMonitor.WaitUntilSafe", "safety.waitUntilSafe", "Wait until safe"),
    ("SequenceItem.Switch.SetSwitchValue", "switch.setSwitchValue", "Set switch value"),
    ("SequenceItem.Utility.Annotation", "utility.annotation", "Annotation"),
    ("SequenceItem.Utility.ExternalScript", "utility.externalScript", "External script"),
    ("SequenceItem.Utility.LoadImagingLayout", "utility.loadImagingLayout", "Load imaging layout"),
    ("SequenceItem.Utility.MessageBox", "utility.messageBox", "Message box"),
    ("SequenceItem.Utility.SaveSequence", "utility.saveSequence", "Save sequence"),
    ("SequenceItem.Utility.WaitForTimeSpan", "utility.wait", "Wait"),
    ("SequenceItem.Utility.WaitForAltitude", "utility.waitForAltitude", "Wait for altitude"),
    ("SequenceItem.Utility.WaitForMoonAltitude", "utility.waitForMoonAltitude", "Wait for moon altitude"),
    ("SequenceItem.Utility.WaitForSunAltitude", "utility.waitForSunAltitude", "Wait for sun altitude"),
    ("SequenceItem.Utility.WaitForTime", "utility.waitForTime", "Wait for local time"),
    ("SequenceItem.Utility.WaitUntil", "utility.waitUntil", "Wait until"),
    ("SequenceItem.Utility.WaitUntilAboveHorizon", "utility.waitUntilAboveHorizon", "Wait until above horizon"),
    ("SequenceItem.Expressions.Constant", "variable.constant", "Constant"),
    ("SequenceItem.Expressions.GlobalConstant", "variable.globalConstant", "Global constant"),
    ("SequenceItem.Expressions.GlobalVariable", "variable.globalVariable", "Global variable"),
    ("SequenceItem.Expressions.ResetVariable", "variable.resetVariable", "Reset variable"),
    ("SequenceItem.Expressions.ResetVariableToDate", "variable.resetVariableToDate", "Reset variable to date"),
    ("SequenceItem.Expressions.Variable", "variable.variable", "Variable"),
];

#[rustfmt::skip]
const CONDITIONS: &[Row] = &[
    ("Conditions.AboveHorizonCondition", "condition.aboveHorizon", "Above horizon"),
    ("Conditions.AltitudeCondition", "condition.altitude", "Altitude"),
    ("Conditions.LoopCondition", "condition.loopCount", "Repeat a fixed number of times"),
    ("Conditions.LoopWhile", "condition.loopWhile", "Repeat while true"),
    ("Conditions.MoonAltitudeCondition", "condition.moonAltitude", "Moon altitude"),
    ("Conditions.MoonIlluminationCondition", "condition.moonIllumination", "Moon illumination"),
    ("Conditions.SunAltitudeCondition", "condition.sunAltitude", "Sun altitude"),
    ("Conditions.TimeCondition", "condition.time", "Time"),
    ("Conditions.TimeSpanCondition", "condition.timeSpan", "Time span"),
    ("Conditions.SafetyMonitorCondition", "condition.whileSafe", "While safe"),
    ("Conditions.LoopWhileUnsafe", "condition.whileUnsafe", "While unsafe"),
];

#[rustfmt::skip]
const TRIGGERS: &[Row] = &[
    ("Trigger.Autofocus.AutofocusAfterExposures", "trigger.autofocusAfterExposures", "Autofocus after exposures"),
    ("Trigger.Autofocus.AutofocusAfterFilterChange", "trigger.autofocusAfterFilterChange", "Autofocus after filter change"),
    ("Trigger.Autofocus.AutofocusAfterHFRIncreaseTrigger", "trigger.autofocusAfterHfrIncrease", "Autofocus after HFR increase"),
    ("Trigger.Autofocus.AutofocusAfterTemperatureChangeTrigger", "trigger.autofocusAfterTemperatureChange", "Autofocus after temperature change"),
    ("Trigger.Autofocus.AutofocusAfterTimeTrigger", "trigger.autofocusAfterTime", "Autofocus after time"),
    ("Trigger.Platesolving.CenterAfterDriftTrigger", "trigger.centerAfterDrift", "Center after drift"),
    ("Trigger.Utility.CustomTrigger", "trigger.customTrigger", "Custom trigger"),
    ("Trigger.Guider.DitherAfterExposures", "trigger.ditherAfterExposures", "Dither after exposures"),
    ("Trigger.MeridianFlip.MeridianFlipTrigger", "trigger.meridianFlip", "Meridian flip"),
    ("Trigger.MeridianFlip.ProgrammableMeridianFlipTrigger", "trigger.programmableMeridianFlip", "Programmable meridian flip"),
    ("Trigger.Connect.ReconnectTrigger", "trigger.reconnect", "Reconnect"),
    ("Trigger.Connect.ReconnectOnDownloadFailure", "trigger.reconnectOnDownloadFailure", "Reconnect on download failure"),
    ("Trigger.Guider.RestoreGuiding", "trigger.restoreGuiding", "Restore guiding"),
    ("Trigger.Dome.SynchronizeDomeTrigger", "trigger.synchronizeDome", "Synchronize dome"),
    ("Trigger.SafetyMonitor.TriggerOnUnsafe", "trigger.triggerOnUnsafe", "Trigger on unsafe"),
];

const GROUPS: &[(ItemCategory, &[Row])] = &[
    (ItemCategory::Container, CONTAINERS),
    (ItemCategory::Instruction, INSTRUCTIONS),
    (ItemCategory::Condition, CONDITIONS),
    (ItemCategory::Trigger, TRIGGERS),
];

pub(super) fn entries() -> impl Iterator<Item = (ItemCategory, Row)> {
    GROUPS
        .iter()
        .flat_map(|(category, rows)| rows.iter().map(|row| (*category, *row)))
}
