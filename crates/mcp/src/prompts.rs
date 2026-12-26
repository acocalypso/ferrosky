// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! MCP prompts: short workflows that tell an agent which tools to call, in which order.
//!
//! A prompt carries no authority. Every step still goes through the tools, which check the scope
//! and ask for confirmation where the rules in [`crate::confirm`] say so.

use serde_json::{Map, Value};

/// An argument of a prompt.
#[derive(Clone, Copy, Debug)]
pub struct PromptArg {
    /// Name.
    pub name: &'static str,
    /// What it means.
    pub description: &'static str,
    /// The client must supply it.
    pub required: bool,
}

/// One prompt.
#[derive(Clone, Copy, Debug)]
pub struct PromptDef {
    /// Name.
    pub name: &'static str,
    /// What the workflow does.
    pub description: &'static str,
    /// Arguments.
    pub args: &'static [PromptArg],
    /// The instruction text, from the arguments.
    pub text: fn(&Map<String, Value>) -> String,
}

fn arg<'a>(args: &'a Map<String, Value>, name: &str) -> Option<&'a str> {
    args.get(name)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn plan_tonight(args: &Map<String, Value>) -> String {
    let focus = arg(args, "target").map_or_else(
        || "Pick one to three targets from `find_targets` that are well placed tonight.".to_owned(),
        |t| format!("The user wants to image `{t}`; look it up with `find_targets`."),
    );
    format!(
        "Plan tonight's imaging session.\n\
         1. Call `get_night` for the dark window and the moon, and `get_status` for what is \
            connected.\n\
         2. {focus}\n\
         3. For each candidate say when it is above the horizon inside the dark window and how \
            close the moon is.\n\
         4. Propose exposures and counts. Build the sequence with `add_target` only after the \
            user agrees; do not start anything yet."
    )
}

fn diagnose_guiding(_: &Map<String, Value>) -> String {
    "Diagnose the guiding.\n\
     1. Call `get_guider_report` for the RMS and the corrections, and \
        `get_guiding_coach_report` for the findings of the coach.\n\
     2. Call `list_guide_incidents` and read the newest with `get_guide_incident`.\n\
     3. Name the likely cause (polar alignment, balance, backlash, seeing, clouds, a loose \
        guide scope) with the numbers that support it.\n\
     4. Suggest one change at a time. Change nothing without asking."
        .to_owned()
}

fn start_session(args: &Map<String, Value>) -> String {
    let target = arg(args, "target").map_or_else(
        || "the loaded sequence".to_owned(),
        |t| format!("the target `{t}`"),
    );
    format!(
        "Start the imaging session for {target}.\n\
         1. Call `get_status`. Connect missing devices with `connect_device`; unpark the mount \
            with `unpark_mount`.\n\
         2. Check `get_night`: do not start in daylight.\n\
         3. Call `get_sequence`. If nothing is loaded, build it with `add_target`.\n\
         4. Cool the camera with `cool_camera`, then `start_sequence`.\n\
         5. Report what runs and how to watch it (`get_status`, `get_events`)."
    )
}

fn end_of_night(_: &Map<String, Value>) -> String {
    "Close the night.\n\
     1. Call `get_sequence`; if it still runs, ask whether to wait or `stop_sequence`.\n\
     2. Call `secure_observatory` (parks the mount, closes the dome and the flat cover, \
        optionally warms the camera with `warm_camera`).\n\
     3. Summarise the night with `get_session_summary` and `get_recent_images`.\n\
     4. List problems from `read_log` that need attention."
        .to_owned()
}

fn troubleshoot_focus(_: &Map<String, Value>) -> String {
    "Troubleshoot the focus.\n\
     1. Call `get_recent_images` and compare the HFR and the star count over time.\n\
     2. Call `get_status` for the focuser position and the temperature.\n\
     3. If the HFR grew, run `run_autofocus` and compare with the last result; if it fails, \
        read `read_log` and look at a frame with `get_image`.\n\
     4. Say whether the cause looks like temperature drift, a filter offset, backlash or \
        seeing."
        .to_owned()
}

/// The prompts of the server.
pub const PROMPTS: &[PromptDef] = &[
    PromptDef {
        name: "plan_tonight",
        description: "Plan tonight's imaging: dark window, moon and good targets.",
        args: &[PromptArg {
            name: "target",
            description: "A target to plan for, for example `M 31`.",
            required: false,
        }],
        text: plan_tonight,
    },
    PromptDef {
        name: "diagnose_guiding",
        description: "Find out why guiding is poor and suggest one change.",
        args: &[],
        text: diagnose_guiding,
    },
    PromptDef {
        name: "start_session",
        description: "Connect, check the night, load a sequence and start imaging.",
        args: &[PromptArg {
            name: "target",
            description: "The target to image. Default: the loaded sequence.",
            required: false,
        }],
        text: start_session,
    },
    PromptDef {
        name: "end_of_night",
        description: "Make the observatory safe and summarise the night.",
        args: &[],
        text: end_of_night,
    },
    PromptDef {
        name: "troubleshoot_focus",
        description: "Find out why the stars got soft and refocus.",
        args: &[],
        text: troubleshoot_focus,
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_only_name_tools_that_exist() {
        let names: Vec<&str> = crate::core_tools::specs().iter().map(|s| s.name).collect();
        for prompt in PROMPTS {
            let text = (prompt.text)(&Map::new());
            for part in text.split('`').skip(1).step_by(2) {
                let first = part.split(' ').next().unwrap_or_default();
                if first.contains('_') && first.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
                {
                    assert!(names.contains(&first), "{} names `{first}`", prompt.name);
                }
            }
        }
    }
}
