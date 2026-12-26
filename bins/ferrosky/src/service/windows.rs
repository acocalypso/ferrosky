// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use anyhow::Context as _;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::{ffi::OsString, fs, path::Path};

use super::{Runner, run_checked};

const REGISTER: &str = include_str!("../../../../packaging/windows/register-task.ps1");

pub(super) fn install_task(
    runner: &mut impl Runner,
    daemon: &Path,
    instance: &str,
) -> anyhow::Result<String> {
    let name = format!("Ferrosky ({instance})");
    let path = encoded(daemon.to_str().context("the daemon path must be Unicode")?);
    let launcher = encoded(&format!(
        "$ErrorActionPreference = 'Stop'\n\
         $daemon = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String('{path}'))\n\
         $process = Start-Process -FilePath $daemon -ArgumentList '--instance {instance}' \
         -WindowStyle Hidden -Wait -PassThru\nexit $process.ExitCode\n"
    ));
    let register = encoded(&format!(
        "$TaskName = '{name}'\n$Launcher = '{launcher}'\n{REGISTER}"
    ));
    run_encoded(runner, register)?;
    Ok(format!(
        "Registered logon task {name} for the current user."
    ))
}

pub(super) fn uninstall_task(runner: &mut impl Runner, instance: &str) -> anyhow::Result<String> {
    let name = format!("Ferrosky ({instance})");
    let script = format!(
        "$ErrorActionPreference = 'Stop'\n\
         $name = '{name}'\n\
         $user = [Security.Principal.WindowsIdentity]::GetCurrent().Name\n\
         $task = Get-ScheduledTask -TaskName $name -TaskPath '\\' -ErrorAction SilentlyContinue\n\
         if (-not $task) {{ exit 0 }}\n\
         if ($task.Description -ne \"Ferrosky daemon autostart for $user\") {{\n\
           throw 'The task belongs to another installation.'\n\
         }}\n\
         if ($task.State -eq 'Running') {{ Stop-ScheduledTask -InputObject $task }}\n\
         Unregister-ScheduledTask -InputObject $task -Confirm:$false\n"
    );
    run_encoded(runner, encoded(&script))?;
    Ok(format!("Stopped and removed logon task {name}."))
}

struct Registration {
    name: String,
    account: String,
    command: String,
}

impl Registration {
    fn new(daemon: &Path, instance: &str) -> anyhow::Result<Self> {
        let path = daemon.to_str().context("the daemon path must be Unicode")?;
        anyhow::ensure!(
            !path.contains('"') && !path.chars().any(char::is_control),
            "the daemon path contains invalid characters"
        );
        let name = format!("Ferrosky-{instance}");
        Ok(Self {
            account: format!(r"NT SERVICE\{name}"),
            command: format!("\"{path}\" --service --windows-service --instance {instance}"),
            name,
        })
    }

    fn query(&self, runner: &mut impl Runner) -> anyhow::Result<Option<Installed>> {
        let script = format!(
            "$ErrorActionPreference = 'Stop'\n\
             [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)\n\
             $service = Get-CimInstance -ClassName Win32_Service -Filter \"Name = '{}'\"
             if ($service) {{ $service | Select-Object PathName, StartName, State | ConvertTo-Json -Compress }}",
            self.name
        );
        let output = run_encoded(runner, encoded(&script))?;
        let output = std::str::from_utf8(&output)?.trim();
        if output.is_empty() {
            return Ok(None);
        }
        let old: Installed =
            serde_json::from_str(output).context("reading the SCM registration")?;
        anyhow::ensure!(
            old.start_name.eq_ignore_ascii_case(&self.account)
                && old.path_name.eq_ignore_ascii_case(&self.command),
            "Windows service {} belongs to a different installation",
            self.name
        );
        Ok(Some(old))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Installed {
    path_name: String,
    start_name: String,
    state: String,
}

pub(super) fn install_system(
    runner: &mut impl Runner,
    daemon: &Path,
    data: &Path,
    instance: &str,
) -> anyhow::Result<String> {
    let service = Registration::new(daemon, instance)?;
    let installed = service.query(runner)?;
    if installed.is_none() {
        sc(
            runner,
            &[
                "create",
                &service.name,
                "binPath=",
                &service.command,
                "start=",
                "auto",
                "obj=",
                &service.account,
                "displayname=",
                &format!("Ferrosky ({instance})"),
            ],
        )?;
    }
    let finish: anyhow::Result<()> = (|| {
        sc(runner, &["sidtype", &service.name, "unrestricted"])?;
        secure_data_dir(runner, data, &service.name)?;
        if installed.as_ref().is_none_or(|old| old.state == "Stopped") {
            sc(runner, &["start", &service.name])?;
        }
        Ok(())
    })();
    if finish.is_err() && installed.is_none() {
        let _ = sc(runner, &["delete", &service.name]);
    }
    finish?;
    Ok(format!("Installed Windows service {}.", service.name))
}

fn secure_data_dir(runner: &mut impl Runner, data: &Path, name: &str) -> anyhow::Result<()> {
    fs::create_dir_all(data)?;
    let metadata = fs::symlink_metadata(data)?;
    anyhow::ensure!(
        metadata.is_dir() && !metadata.file_type().is_symlink(),
        "invalid service data directory"
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        anyhow::ensure!(
            metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "the service data directory is a reparse point"
        );
    }
    let output = sc(runner, &["showsid", name])?;
    let sid = String::from_utf8_lossy(&output);
    let sid = sid
        .split_whitespace()
        .find(|token| {
            token.starts_with("S-1-5-80-")
                && token
                    .bytes()
                    .all(|byte| matches!(byte, b'S' | b'-' | b'0'..=b'9'))
        })
        .context("reading the virtual service account SID")?;
    run_checked(
        runner,
        "icacls.exe",
        &[
            data.as_os_str().into(),
            "/inheritance:r".into(),
            "/grant:r".into(),
            "*S-1-5-18:(OI)(CI)F".into(),
            "*S-1-5-32-544:(OI)(CI)F".into(),
            format!("*{sid}:(OI)(CI)M").into(),
        ],
    )?;
    Ok(())
}

pub(super) fn uninstall_system(
    runner: &mut impl Runner,
    daemon: &Path,
    instance: &str,
) -> anyhow::Result<String> {
    let service = Registration::new(daemon, instance)?;
    if let Some(installed) = service.query(runner)? {
        if installed.state != "Stopped" {
            let script = format!(
                "$ErrorActionPreference = 'Stop'\n\
                 $service = Get-Service -Name '{}'\n\
                 try {{\n\
                   Stop-Service -InputObject $service\n\
                   $service.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(20))\n\
                 }} finally {{ $service.Dispose() }}",
                service.name
            );
            run_encoded(runner, encoded(&script))?;
        }
        sc(runner, &["delete", &service.name])?;
    }
    Ok(format!(
        "Stopped and removed Windows service {}.",
        service.name
    ))
}

fn sc(runner: &mut impl Runner, args: &[&str]) -> anyhow::Result<Vec<u8>> {
    let args: Vec<OsString> = args.iter().map(OsString::from).collect();
    run_checked(runner, "sc.exe", &args)
}

fn run_encoded(runner: &mut impl Runner, script: String) -> anyhow::Result<Vec<u8>> {
    let mut args: Vec<OsString> = [
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-EncodedCommand",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();
    args.push(script.into());
    run_checked(runner, "powershell.exe", &args)
}

fn encoded(script: &str) -> String {
    STANDARD.encode(
        script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{RecordingRunner, response};

    fn decode(script: &str) -> String {
        let raw = STANDARD.decode(script).unwrap();
        let (pairs, remainder) = raw.as_chunks::<2>();
        assert_eq!(remainder, [] as [u8; 0]);
        let words = pairs
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect::<Vec<_>>();
        String::from_utf16(&words).unwrap()
    }

    #[test]
    fn windows_keeps_daemon_hidden_in_the_interactive_user_session() {
        let mut runner = RecordingRunner {
            calls: Vec::new(),
            responses: [response(true, b""), response(true, b"")].into(),
        };
        let daemon = r"C:\Ferrosky's Käte’s Tools\ferroskyd.exe";
        install_task(&mut runner, Path::new(daemon), "rig2").unwrap();
        let (program, args) = &runner.calls[0];
        assert_eq!(program, "powershell.exe");
        assert_eq!(
            &args[..4],
            [
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-EncodedCommand"
            ]
        );
        let script = decode(args[4].to_str().unwrap());
        assert!(script.contains("$TaskName = 'Ferrosky (rig2)'"));
        assert!(script.contains("-LogonType Interactive"));
        assert!(script.contains("-AtLogOn -User $user"));
        let launcher = script
            .lines()
            .nth(1)
            .unwrap()
            .strip_prefix("$Launcher = '")
            .unwrap()
            .strip_suffix('\'')
            .unwrap();
        let launcher = decode(launcher);
        let path = launcher.lines().nth(1).unwrap().split('\'').nth(1).unwrap();
        assert_eq!(decode(path), daemon);
        assert!(
            launcher
                .contains("-FilePath $daemon -ArgumentList '--instance rig2' -WindowStyle Hidden")
        );
        assert!(!launcher.contains("--service"));
        uninstall_task(&mut runner, "rig2").unwrap();
        let uninstall = decode(runner.calls[1].1[4].to_str().unwrap());
        assert!(uninstall.contains("Unregister-ScheduledTask -InputObject $task -Confirm:$false"));
    }

    #[test]
    fn windows_headless_registers_and_removes_the_virtual_account_service() {
        let root = tempfile::tempdir().unwrap();
        let daemon = Path::new(r"C:\Program Files\Ferrosky\ferroskyd.exe");
        let registration = Registration::new(daemon, "rig2").unwrap();
        let installed = serde_json::json!({
            "PathName": registration.command,
            "StartName": registration.account,
            "State": "Running"
        })
        .to_string();
        let mut runner = RecordingRunner {
            calls: Vec::new(),
            responses: [
                response(true, b""),
                response(true, b""),
                response(true, b""),
                response(true, b"SID: S-1-5-80-1-2-3-4-5\n"),
                response(true, b""),
                response(true, b""),
                response(true, installed.as_bytes()),
                response(true, b""),
                response(true, b""),
            ]
            .into(),
        };
        install_system(&mut runner, daemon, root.path(), "rig2").unwrap();
        let (program, args) = &runner.calls[1];
        assert_eq!(program, "sc.exe");
        assert_eq!(args[0], "create");
        assert_eq!(
            args[3],
            r#""C:\Program Files\Ferrosky\ferroskyd.exe" --service --windows-service --instance rig2"#
        );
        assert_eq!(args[7], r"NT SERVICE\Ferrosky-rig2");
        assert_eq!(runner.calls[4].0, "icacls.exe");
        assert_eq!(runner.calls[5].1, ["start", "Ferrosky-rig2"]);
        uninstall_system(&mut runner, daemon, "rig2").unwrap();
        assert_eq!(runner.calls[8].1, ["delete", "Ferrosky-rig2"]);
        assert!(root.path().exists());
    }

    #[test]
    fn windows_refuses_to_delete_an_unrelated_service_of_the_same_name() {
        let mut runner = RecordingRunner {
            calls: Vec::new(),
            responses: [response(
                true,
                br#"{"PathName":"C:\\other.exe","StartName":"LocalSystem","State":"Stopped"}"#,
            )]
            .into(),
        };
        let daemon = Path::new(r"C:\Program Files\Ferrosky\ferroskyd.exe");
        assert!(uninstall_system(&mut runner, daemon, "rig2").is_err());
        assert_eq!(runner.calls.len(), 1);
    }
}
