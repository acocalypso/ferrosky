// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

use anyhow::Context as _;
use std::{ffi::OsString, path::PathBuf, process::Command};

use super::ServiceOptions;

#[cfg(any(target_os = "linux", test))]
mod linux;
#[cfg(any(target_os = "macos", test))]
mod macos;
mod protected;
#[cfg(any(windows, test))]
mod windows;

struct Response {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

trait Runner {
    fn run(&mut self, program: &str, args: &[OsString]) -> anyhow::Result<Response>;
}

struct ProcessRunner;

impl Runner for ProcessRunner {
    fn run(&mut self, program: &str, args: &[OsString]) -> anyhow::Result<Response> {
        #[cfg(windows)]
        let executable = {
            let system = std::env::var_os("SystemRoot")
                .context("locating Windows system commands")
                .map(PathBuf::from)?
                .join("System32");
            let relative = match program {
                "powershell.exe" => "WindowsPowerShell/v1.0/powershell.exe",
                "sc.exe" | "icacls.exe" => program,
                _ => anyhow::bail!("unsupported Windows system command: {program}"),
            };
            system.join(relative)
        };
        #[cfg(not(windows))]
        let executable = program;
        let mut command = Command::new(executable);
        command.args(args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let output = command
            .output()
            .with_context(|| format!("running {program}"))?;
        Ok(Response {
            success: output.status.success(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

fn run_checked(
    runner: &mut impl Runner,
    program: &str,
    args: &[OsString],
) -> anyhow::Result<Vec<u8>> {
    let output = runner.run(program, args)?;
    if output.success {
        return Ok(output.stdout);
    }
    let message = if output.stderr.is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    anyhow::bail!(
        "{program} failed: {}",
        String::from_utf8_lossy(message).trim()
    )
}

#[cfg(any(unix, windows))]
fn sibling_daemon() -> anyhow::Result<PathBuf> {
    let name = if cfg!(windows) {
        "ferroskyd.exe"
    } else {
        "ferroskyd"
    };
    let daemon = std::env::current_exe()
        .context("locating ferrosky")?
        .with_file_name(name);
    anyhow::ensure!(daemon.is_file(), "{} is missing", daemon.display());
    Ok(daemon)
}

#[cfg(any(unix, test))]
fn install_file(path: &std::path::Path, text: &str) -> anyhow::Result<()> {
    use std::{fs, io::Write as _};
    let parent = path.parent().context("missing installation directory")?;
    fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let mut temp = tempfile::Builder::new()
        .suffix(".part")
        .tempfile_in(parent)
        .with_context(|| format!("writing {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o644))?;
    }
    temp.write_all(text.as_bytes())?;
    match temp.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
            let installed =
                fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            anyhow::ensure!(
                installed == text.as_bytes(),
                "{} already contains a different definition",
                path.display()
            );
            Ok(())
        }
        Err(error) => Err(error.error).with_context(|| format!("installing {}", path.display())),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(super) fn install(install: &ServiceOptions) -> anyhow::Result<String> {
    let mut runner = ProcessRunner;
    #[cfg(target_os = "linux")]
    {
        use std::path::Path;
        if install.user {
            let dirs =
                directories::BaseDirs::new().context("locating the user config directory")?;
            linux::install_user(
                &mut runner,
                dirs.config_dir(),
                &sibling_daemon()?,
                &install.instance,
            )
        } else {
            let daemon = Path::new("/usr/bin/ferroskyd");
            anyhow::ensure!(daemon.is_file(), "{} is missing", daemon.display());
            protected::ensure_protected(daemon)?;
            linux::install_system(
                &mut runner,
                Path::new("/etc/systemd/system"),
                &[
                    Path::new("/usr/lib/systemd/system"),
                    Path::new("/lib/systemd/system"),
                ],
                &install.instance,
            )
        }
    }
    #[cfg(target_os = "macos")]
    {
        let daemon = sibling_daemon()?;
        if install.user {
            let dirs = directories::BaseDirs::new().context("locating the user home directory")?;
            macos::install_agent(&mut runner, dirs.home_dir(), &daemon, &install.instance)
        } else {
            protected::ensure_protected(&daemon)?;
            let roots = ferrosky_app::paths::Roots::resolve(
                None,
                &ferrosky_app::config::PathsConfig::default(),
                true,
            );
            macos::install_system(
                &mut runner,
                std::path::Path::new("/Library/LaunchDaemons"),
                &roots.config,
                &daemon,
                &install.instance,
            )
        }
    }
    #[cfg(windows)]
    {
        let daemon = sibling_daemon()?;
        if install.user {
            windows::install_task(&mut runner, &daemon, &install.instance)
        } else {
            protected::ensure_protected(&daemon)?;
            let roots = ferrosky_app::paths::Roots::resolve(
                None,
                &ferrosky_app::config::PathsConfig::default(),
                true,
            );
            windows::install_system(&mut runner, &daemon, &roots.config, &install.instance)
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(super) fn install(_install: &ServiceOptions) -> anyhow::Result<String> {
    anyhow::bail!("service installation supports Linux, macOS and Windows")
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(super) fn uninstall(options: &ServiceOptions) -> anyhow::Result<String> {
    let mut runner = ProcessRunner;
    #[cfg(target_os = "linux")]
    {
        linux::uninstall(&mut runner, options.user, &options.instance)
    }
    #[cfg(target_os = "macos")]
    {
        let daemon = sibling_daemon()?;
        if options.user {
            let dirs = directories::BaseDirs::new().context("locating the user home directory")?;
            macos::uninstall_agent(&mut runner, dirs.home_dir(), &daemon, &options.instance)
        } else {
            macos::uninstall_system(
                &mut runner,
                std::path::Path::new("/Library/LaunchDaemons"),
                &daemon,
                &options.instance,
            )
        }
    }
    #[cfg(windows)]
    {
        if options.user {
            windows::uninstall_task(&mut runner, &options.instance)
        } else {
            windows::uninstall_system(&mut runner, &sibling_daemon()?, &options.instance)
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(super) fn uninstall(_options: &ServiceOptions) -> anyhow::Result<String> {
    anyhow::bail!("service uninstallation supports Linux, macOS and Windows")
}

#[cfg(test)]
struct RecordingRunner {
    calls: Vec<(String, Vec<OsString>)>,
    responses: std::collections::VecDeque<Response>,
}

#[cfg(test)]
impl Runner for RecordingRunner {
    fn run(&mut self, program: &str, args: &[OsString]) -> anyhow::Result<Response> {
        self.calls.push((program.to_owned(), args.to_vec()));
        self.responses.pop_front().context("unexpected process")
    }
}

#[cfg(test)]
fn response(success: bool, stdout: &[u8]) -> Response {
    Response {
        success,
        stdout: stdout.to_vec(),
        stderr: Vec::new(),
    }
}
