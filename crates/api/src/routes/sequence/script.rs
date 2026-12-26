// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Daemon-registered programs invoked by native sequence instructions.

use std::{collections::BTreeMap, process::Stdio};

use ferrosky_app::config::SequenceCommand;
use ferrosky_core::CancellationToken;
use ferrosky_sequencer::Node;
use serde_json::Value;
use tokio::process::Command;

/// Check that the sequence selects a registered executable.
pub(super) fn validate(
    commands: &BTreeMap<String, SequenceCommand>,
    node: &Node,
) -> Result<(), String> {
    registered_command(commands, node).map(|_| ())
}

/// Run a registered executable with its fixed arguments and await its exit.
pub(super) async fn execute(
    commands: &BTreeMap<String, SequenceCommand>,
    node: &Node,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let command = registered_command(commands, node)?;
    if cancel.is_cancelled() {
        return Ok(());
    }

    let mut process = Command::new(&command.executable);
    process
        .args(&command.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    process.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = process
        .spawn()
        .map_err(|error| format!("could not launch the registered sequence command: {error}"))?;

    let status = tokio::select! {
        biased;
        () = cancel.cancelled() => {
            child.kill().await.map_err(|error| {
                format!("could not stop the sequence command: {error}")
            })?;
            return Ok(());
        }
        status = child.wait() => status.map_err(|error| {
            format!("could not wait for the sequence command: {error}")
        })?,
    };
    if !status.success() {
        return Err(format!("the sequence command failed ({status})"));
    }
    Ok(())
}

fn registered_command<'a>(
    commands: &'a BTreeMap<String, SequenceCommand>,
    node: &Node,
) -> Result<&'a SequenceCommand, String> {
    let id = node
        .params
        .get("commandId")
        .and_then(Value::as_str)
        .filter(|id| !id.trim().is_empty())
        .ok_or("External Script requires a registered commandId")?;
    if node.params.len() != 1 {
        return Err("External Script accepts only commandId".into());
    }
    let command = commands
        .get(id)
        .ok_or("the selected sequence command is not registered in the daemon configuration")?;
    if !command.executable.is_absolute() {
        return Err("a registered sequence command requires an absolute executable path".into());
    }
    #[cfg(windows)]
    if !command
        .executable
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
    {
        return Err("a registered Windows sequence command requires an .exe file".into());
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn node() -> Node {
        let mut node = Node::new("utility.externalScript");
        node.params.insert("commandId".into(), json!("configured"));
        node
    }

    #[test]
    fn command_must_be_named_and_registered_by_the_operator() {
        let commands = BTreeMap::new();
        let mut node = node();
        assert!(
            validate(&commands, &node)
                .unwrap_err()
                .contains("not registered")
        );

        node.params.clear();
        assert!(validate(&commands, &node).unwrap_err().contains("requires"));
        node.params.insert("commandId".into(), json!("configured"));
        node.params.insert("args".into(), json!(["--invalid"]));
        assert!(
            validate(&commands, &node)
                .unwrap_err()
                .contains("only commandId")
        );
    }

    #[tokio::test]
    async fn command_exit_status_is_checked() {
        let node = node();
        let mut command = SequenceCommand {
            executable: std::env::current_exe().unwrap(),
            args: vec!["--list".into()],
        };
        let cancel = CancellationToken::new();
        let mut commands = BTreeMap::from([("configured".to_owned(), command.clone())]);
        execute(&commands, &node, &cancel).await.unwrap();

        command.args = vec!["--unrecognized-ferrosky-test-option".into()];
        commands.insert("configured".into(), command);
        assert!(
            execute(&commands, &node, &cancel)
                .await
                .unwrap_err()
                .contains("command failed")
        );
    }
}
