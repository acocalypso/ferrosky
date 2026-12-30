// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The INDI step of `ferrosky setup`: installs `indiserver` and the drivers that the user picks
//! from the packages of the distribution (Debian, Ubuntu, Raspberry Pi OS, Arch Linux).

use std::io::Write as _;
use std::path::Path;
use std::process::Command;

use anyhow::bail;
use ferrosky_client::Client;

use crate::daemon::block_on;
use crate::i18n::{Language, say};

/// The word for `--indi` that stands for the server and its own drivers alone.
const SERVER: &str = "server";

/// What a driver package is for, where its own description does not name the devices.
const KNOWN: &[(&str, &str)] = &[
    (
        "indi-eqmod",
        "Sky-Watcher and Orion mounts: HEQ5, EQ6, AZ-GTi, EQDIR cable",
    ),
    ("indi-gphoto", "Canon, Nikon, Sony and Fujifilm cameras"),
    ("indi-asi", "ZWO cameras, filter wheels and focusers"),
];

/// The package manager of the distribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Manager {
    Apt,
    Pacman,
}

/// A driver package that is not installed yet.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Package {
    name: String,
    about: String,
}

impl Manager {
    pub(super) fn detect() -> Option<Self> {
        if !cfg!(target_os = "linux") {
            return None;
        }
        let exists = |program: &str| Path::new("/usr/bin").join(program).exists();
        if exists("apt-get") && exists("apt-cache") {
            Some(Self::Apt)
        } else {
            exists("pacman").then_some(Self::Pacman)
        }
    }

    const fn server(self) -> &'static str {
        match self {
            Self::Apt => "indi-bin",
            Self::Pacman => "libindi",
        }
    }

    fn install(self, packages: &[String]) -> Vec<String> {
        let words: &[&str] = match self {
            Self::Apt => &["apt-get", "install", "-y"],
            Self::Pacman => &["pacman", "-S", "--needed", "--noconfirm"],
        };
        let words = words.iter().map(|word| (*word).to_owned());
        words.chain(packages.iter().cloned()).collect()
    }

    /// Driver packages of the distribution that are not installed. Arch Linux has them in the
    /// AUR only, which no program should install from without a look at the package.
    fn drivers(self) -> Vec<Package> {
        if self == Self::Pacman {
            return Vec::new();
        }
        let found = output("apt-cache", &["search", "--names-only", "^indi-"]);
        let format = "-f=${Package} ${db:Status-Abbrev}\n";
        let installed = output("dpkg-query", &["-W", format, "indi-*"]);
        packages(&found, &installed)
    }
}

fn output(program: &str, arguments: &[&str]) -> String {
    Command::new(program)
        .args(arguments)
        .env("LC_ALL", "C.UTF-8")
        .output()
        .map_or_default(|output| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Reads `apt-cache search` and leaves out what `dpkg-query` calls installed.
fn packages(found: &str, installed: &str) -> Vec<Package> {
    let installed: Vec<&str> = installed
        .lines()
        .filter_map(|line| line.split_once(" ii").map(|(name, _)| name))
        .collect();
    let mut packages: Vec<_> = found
        .lines()
        .filter_map(|line| line.split_once(" - "))
        .filter(|(name, _)| {
            *name != "indi-bin"
                && !name.ends_with("-dbg")
                && !name.ends_with("-dev")
                && !installed.contains(name)
        })
        .map(|(name, about)| Package {
            name: name.to_owned(),
            about: KNOWN
                .iter()
                .find_map(|(known, text)| (*known == name).then_some(*text))
                .unwrap_or_else(|| about.trim())
                .to_owned(),
        })
        .collect();
    packages.sort_by(|left, right| left.name.cmp(&right.name));
    packages.dedup_by(|left, right| left.name == right.name);
    packages
}

/// The packages that `line` names by number or name, or the first word that fits none.
fn choose(line: &str, packages: &[Package]) -> Result<Vec<String>, String> {
    let mut chosen = Vec::new();
    for word in line.split([',', ' ', '\t']).map(str::trim) {
        if word.is_empty() {
            continue;
        }
        let package = match word.parse::<usize>() {
            Ok(number) => number.checked_sub(1).and_then(|index| packages.get(index)),
            Err(_) => packages.iter().find(|package| {
                package.name == word || package.name.strip_prefix("indi-") == Some(word)
            }),
        };
        let name = package.ok_or_else(|| word.to_owned())?.name.clone();
        if !chosen.contains(&name) {
            chosen.push(name);
        }
    }
    Ok(chosen)
}

fn ask(language: Language, packages: &[Package]) -> anyhow::Result<Vec<String>> {
    println!("{}", say!(language, "cli-setup-indi-list"));
    for (index, package) in packages.iter().enumerate() {
        println!("  {:>2}  {}  {}", index + 1, package.name, package.about);
    }
    loop {
        print!("{} ", say!(language, "cli-setup-indi-which"));
        std::io::stdout().flush()?;
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line)? == 0 {
            bail!(say!(language, "cli-question-unanswered"));
        }
        match choose(&line, packages) {
            Ok(chosen) => {
                println!();
                return Ok(chosen);
            }
            Err(word) => println!("{}", say!(language, "cli-setup-indi-unknown", name = word)),
        }
    }
}

/// Runs a command with administrator rights and shows its output.
fn as_root(words: &[String]) -> bool {
    let root = output("id", &["-u"]).trim() == "0";
    let mut words = words.to_vec();
    if !root {
        words.insert(0, "sudo".to_owned());
    }
    println!("  {}", words.join(" "));
    Command::new(&words[0])
        .args(&words[1..])
        .status()
        .is_ok_and(|status| status.success())
}

fn refresh(manager: Manager) {
    // Old package lists name versions that the servers no longer have. Without a network the
    // installation tells what is wrong.
    if manager == Manager::Apt {
        as_root(&["apt-get", "update", "-q"].map(str::to_owned));
    }
}

/// A line about the server for the summary, and whether it is installed.
pub(super) fn state(language: Language, client: &Client) -> Option<(String, bool)> {
    let server = block_on(async { Ok(client.indi_server().await?) }).ok()?;
    let installed = server.setup.server_installed;
    let state = if installed {
        say!(language, "cli-setup-installed")
    } else {
        say!(language, "cli-setup-not-installed")
    };
    let line = format!("{}: {state}", say!(language, "cli-setup-indi"));
    Some((line, installed))
}

/// Installs the server and drivers. `wanted` holds the answer of a script. Returns what to do
/// next, or nothing when the user wants no INDI.
pub(super) fn offer(
    language: Language,
    asks: bool,
    client: &Client,
    wanted: &[String],
) -> anyhow::Result<Option<String>> {
    if !asks && wanted.is_empty() {
        return Ok(None);
    }
    let installed = state(language, client).is_some_and(|(_, installed)| installed);
    let Some(manager) = Manager::detect() else {
        if wanted.is_empty() {
            return Ok(None);
        }
        bail!(say!(language, "cli-setup-indi-by-hand"));
    };
    let mut chosen = if wanted.is_empty() {
        let question = if installed {
            say!(language, "cli-setup-indi-more")
        } else {
            say!(language, "cli-setup-indi-question")
        };
        // With the server in place, Arch Linux has nothing more to install from here.
        if (installed && manager == Manager::Pacman) || !language.ask(&question, !installed)? {
            return Ok(None);
        }
        refresh(manager);
        let drivers = manager.drivers();
        if drivers.is_empty() {
            Vec::new()
        } else {
            ask(language, &drivers)?
        }
    } else {
        let names: Vec<_> = wanted.iter().filter(|name| *name != SERVER).collect();
        if manager == Manager::Pacman && !names.is_empty() {
            bail!(say!(language, "cli-setup-indi-aur"));
        }
        refresh(manager);
        let drivers = manager.drivers();
        let mut chosen = Vec::new();
        for name in names {
            match choose(name, &drivers) {
                Ok(packages) => chosen.extend(packages),
                Err(word) => bail!(say!(language, "cli-setup-indi-unknown", name = word)),
            }
        }
        chosen
    };
    if !installed {
        chosen.insert(0, manager.server().to_owned());
    }
    if !chosen.is_empty() {
        let command = manager.install(&chosen);
        if !as_root(&command) {
            // The other answers of the setup still count.
            return Ok(Some(say!(
                language,
                "cli-setup-indi-failed",
                command = format!("sudo {}", command.join(" "))
            )));
        }
        println!();
    }
    let mut text = say!(language, "cli-setup-indi-next");
    if manager == Manager::Pacman {
        text.push('\n');
        text.push_str(&say!(language, "cli-setup-indi-aur"));
    }
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FOUND: &str = "indi-eqmod - INDI EQMod Driver\n\
        indi-bin - INDI server, drivers and tools\n\
        indi-aok - INDI driver for AOK Skywalker\n\
        indi-gphoto - INDI driver for GPhoto (DSLR) Cameras\n\
        indi-sx-dbg - debug symbols\n";

    #[test]
    fn offers_the_packages_that_are_not_installed() {
        let names = |installed| -> Vec<_> {
            packages(FOUND, installed)
                .into_iter()
                .map(|package| package.name)
                .collect()
        };
        assert_eq!(names(""), ["indi-aok", "indi-eqmod", "indi-gphoto"]);
        // A removed package that left its settings can be installed again.
        assert_eq!(
            names("indi-eqmod ii \nindi-gphoto rc \n"),
            ["indi-aok", "indi-gphoto"]
        );
        let eqmod = &packages(FOUND, "")[1];
        assert!(eqmod.about.contains("HEQ5"), "{}", eqmod.about);
    }

    #[test]
    fn takes_numbers_and_names_and_refuses_the_rest() {
        let packages = packages(FOUND, "");
        assert_eq!(choose("\n", &packages), Ok(Vec::new()));
        let both = vec!["indi-eqmod".to_owned(), "indi-gphoto".to_owned()];
        assert_eq!(choose("2, 3 2\n", &packages), Ok(both.clone()));
        assert_eq!(choose("eqmod indi-gphoto", &packages), Ok(both));
        for wrong in ["0", "4", "--purge", "ssh"] {
            assert_eq!(choose(wrong, &packages), Err(wrong.to_owned()));
        }
    }

    #[test]
    fn names_the_command_of_the_distribution() {
        let packages = ["indi-bin".to_owned(), "indi-eqmod".to_owned()];
        assert_eq!(
            Manager::Apt.install(&packages).join(" "),
            "apt-get install -y indi-bin indi-eqmod"
        );
        assert_eq!(
            Manager::Pacman.install(&["libindi".to_owned()]).join(" "),
            "pacman -S --needed --noconfirm libindi"
        );
    }
}
