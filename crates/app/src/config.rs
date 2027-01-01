// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Daemon configuration (`ferroskyd.toml`): deployment data, independent of profiles.

use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

/// Default API port of slot 0.
pub const DEFAULT_PORT: u16 = 7420;

/// Whole daemon configuration.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct DaemonConfig {
    /// HTTP/WS API settings.
    pub api: ApiConfig,
    /// Authentication and network policy.
    pub security: SecurityConfig,
    /// Directory overrides.
    pub paths: PathsConfig,
    /// Filesystem roots exposed through the file API.
    pub files: FilesConfig,
    /// Optional local time-scale reference data.
    pub astrometry: AstrometryConfig,
    /// Site sync policy.
    pub site: SiteConfig,
    /// Time sync policy.
    pub time: TimeConfig,
    /// MCP server (`/mcp`).
    pub mcp: McpConfig,
    /// Live stacking (`/livestack`).
    pub livestack: LivestackConfig,
    /// Directory of local binary catalogue packs.
    pub catalog_dir: Option<PathBuf>,
    /// Simulator configuration (opaque to this layer).
    pub sim: Option<serde_json::Value>,
    /// Alpaca network discovery and manual server endpoints, when configured.
    pub alpaca: Option<ferrosky_dev_alpaca::AlpacaConfig>,
    /// Remote INDI server, when configured.
    pub indi: Option<ferrosky_indi::provider::IndiConfig>,
    /// Optional native vendor SDK backends.
    pub sdk: Option<crate::sdk::SdkConfig>,
    /// How device drivers run (`[drivers]`).
    pub drivers: DriversConfig,
    /// Local Windows ASCOM registration.
    pub ascom: AscomConfig,
    /// Optional local plate solvers. Disabled unless an executable is configured.
    pub platesolve: Option<PlateSolveConfig>,
    /// External sequence commands registered by the daemon operator.
    pub sequence_commands: BTreeMap<String, SequenceCommand>,
    /// Dual-rig group membership; absent for a standalone instance.
    pub peers: Option<ferrosky_coord::config::PeersConfig>,
    /// Logging.
    pub log: LogConfig,
    /// New versions (`[updates]`).
    pub updates: UpdatesConfig,
    /// Plugins (`[plugins]`).
    pub plugins: PluginsConfig,
}

impl DaemonConfig {
    /// Role of this instance: `standalone` without `[peers]`, else the configured role.
    #[must_use]
    pub fn role(&self) -> ferrosky_proto::InstanceRole {
        self.peers
            .as_ref()
            .map_or(ferrosky_proto::InstanceRole::Standalone, |peers| {
                peers.role.instance_role()
            })
    }
}

/// An external program a sequence may select by its configured identifier.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SequenceCommand {
    /// Absolute path to a local executable.
    pub executable: PathBuf,
    /// Fixed arguments to pass directly to the executable.
    #[serde(default)]
    pub args: Vec<String>,
}

/// Filesystem access configured by the daemon operator.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct FilesConfig {
    /// Absolute directory paths keyed by public root aliases.
    pub roots: BTreeMap<String, PathBuf>,
    /// Maximum accepted upload size in bytes.
    pub max_upload_bytes: u64,
    /// Optional absolute path to the `LibRaw` library used for DSLR image files.
    pub raw_library: Option<PathBuf>,
}

impl Default for FilesConfig {
    fn default() -> Self {
        Self {
            roots: BTreeMap::new(),
            max_upload_bytes: 512 * 1024 * 1024,
            raw_library: None,
        }
    }
}

/// Local astrometry data sources.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct AstrometryConfig {
    /// Local IERS Earth-orientation prediction table.
    pub iers_file: Option<PathBuf>,
}

/// Site sync policy (`[site]`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct SiteConfig {
    /// A sync that moves the site by more than this many kilometres needs `confirm`.
    #[serde(alias = "confirmDistanceKm")]
    pub confirm_distance_km: f64,
}

impl Default for SiteConfig {
    fn default() -> Self {
        Self {
            confirm_distance_km: 10.0,
        }
    }
}

/// Time sync policy (`[time]`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct TimeConfig {
    /// A time sync whose difference is below this many seconds changes nothing.
    #[serde(alias = "minOffsetS")]
    pub min_offset_s: f64,
}

impl Default for TimeConfig {
    fn default() -> Self {
        Self { min_offset_s: 2.0 }
    }
}

/// Live-stacking settings (`[livestack]`). The service is always built; it holds no memory until
/// a session starts.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct LivestackConfig {
    /// Memory all running sessions may hold together, in MiB. A session that would exceed it
    /// is refused with the reason `livestack-memory-budget`.
    #[serde(alias = "memoryBudgetMiB")]
    pub memory_budget_mib: u64,
    /// Threads the stacking pool uses. Keep it below the core count so capture stays unaffected.
    pub threads: usize,
    /// Binning of a session that names none: 2 on arm64, 1 elsewhere.
    #[serde(alias = "defaultBinning")]
    pub default_binning: u8,
}

impl Default for LivestackConfig {
    fn default() -> Self {
        Self {
            memory_budget_mib: 512,
            threads: 2,
            default_binning: if cfg!(target_arch = "aarch64") { 2 } else { 1 },
        }
    }
}

/// Where new versions come from (`[updates]`). Whether the daemon looks once a day is a choice in
/// the apps.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct UpdatesConfig {
    /// Address of the releases; `None` uses the official ones.
    pub url: Option<String>,
    /// minisign public key of these releases. Needed with `url`: an unsigned release is never
    /// used. On Linux the update service knows only the official key; see `packaging/README.md`.
    pub key: Option<String>,
}

/// Plugin settings (`[plugins]`, P1).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PluginsConfig {
    /// URL of the catalogue index (`index.json`); `None` uses the official catalogue.
    #[serde(alias = "catalogUrl")]
    pub catalog_url: Option<String>,
    /// minisign public key of that catalogue. Needed with `catalogUrl`: an index without a good
    /// signature is never used.
    #[serde(alias = "catalogKey")]
    pub catalog_key: Option<String>,
    /// Slots of a plugin frame-stream ring.
    #[serde(alias = "frameSlots")]
    pub frame_slots: u32,
}

impl Default for PluginsConfig {
    fn default() -> Self {
        Self {
            catalog_url: None,
            catalog_key: None,
            frame_slots: 8,
        }
    }
}

/// MCP server settings (`[mcp]`). The endpoint needs the `mcp` feature of `ferrosky-api`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct McpConfig {
    /// Serve `/mcp`.
    pub enabled: bool,
    /// Scope of a caller without a token (loopback only; remote callers need a token).
    #[serde(alias = "tokenlessScope")]
    pub tokenless_scope: ferrosky_proto::Scope,
    /// Browser origins that may use the endpoint besides loopback, private networks, `.local`
    /// and the host name.
    #[serde(alias = "allowedOrigins")]
    pub allowed_origins: Vec<String>,
    /// Most open sessions (protocol versions before 2026-07-28).
    #[serde(alias = "maxSessions")]
    pub max_sessions: u32,
    /// A session without traffic ends after this many seconds.
    #[serde(alias = "sessionIdleS")]
    pub session_idle_s: u64,
    /// Enabled toolsets: `core` (always on), `operations` and `sequencer`.
    pub toolsets: Vec<String>,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            tokenless_scope: ferrosky_proto::Scope::Read,
            allowed_origins: Vec::new(),
            max_sessions: 8,
            session_idle_s: 900,
            toolsets: vec!["core".to_owned()],
        }
    }
}

/// API listener settings.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct ApiConfig {
    /// TCP port. Only honoured as an explicit choice when [`ApiConfig::port_explicit`] is set.
    pub port: u16,
    /// True when the file set `api.port` (filled by [`load`], never serialised).
    #[serde(skip)]
    pub port_explicit: bool,
    /// The configuration explicitly disables discovery, including web sharing announcements.
    #[serde(skip)]
    pub mdns_disabled: bool,
    /// Optional public web bundle. Relative paths resolve beside the daemon configuration.
    #[serde(
        rename = "staticDir",
        alias = "static_dir",
        skip_serializing_if = "Option::is_none"
    )]
    pub static_dir: Option<PathBuf>,
    /// CORS policy.
    pub cors: CorsConfig,
    /// Optional TLS.
    pub tls: Option<TlsConfig>,
    /// Optional LAN advertisement.
    pub mdns: MdnsConfig,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            port_explicit: false,
            mdns_disabled: false,
            static_dir: None,
            cors: CorsConfig::default(),
            tls: None,
            mdns: MdnsConfig::default(),
        }
    }
}

/// Multicast DNS discovery settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct MdnsConfig {
    /// Advertise reachable API listeners on the local network.
    pub enabled: bool,
}

/// Device driver settings (`[drivers]`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct DriversConfig {
    /// Run each vendor library of `[sdk]` in a process of its own, so that its crash costs only
    /// its own devices. Off loads the libraries into the daemon.
    pub isolate: bool,
}

impl Default for DriversConfig {
    fn default() -> Self {
        Self { isolate: true }
    }
}

/// Windows ASCOM provider settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct AscomConfig {
    /// Discover drivers registered with the local ASCOM Platform.
    pub enabled: bool,
}

/// Installed command-line plate solvers for saved FITS images.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PlateSolveConfig {
    /// Absolute path to the preferred Arcsec executable.
    pub arcsec: Option<PathBuf>,
    /// Optional directory containing Arcsec's ASTAP-compatible star database.
    pub arcsec_database: Option<PathBuf>,
    /// Optional Skyshot overrides (external executable or index directory).
    pub skyshot: Option<SkyshotConfig>,
    /// Absolute path to ASTAP. Used after Arcsec and Skyshot when configured.
    pub astap: Option<PathBuf>,
    /// Absolute path to local astrometry.net `solve-field`.
    pub solve_field: Option<PathBuf>,
    /// Absolute path to `PlateSolve2`.
    pub platesolve2: Option<PathBuf>,
    /// Absolute path to `PlateSolve3`.
    pub platesolve3: Option<PathBuf>,
    /// Absolute path to All Sky Plate Solver.
    pub asps: Option<PathBuf>,
    /// Optional web provider and its explicit upload policy.
    pub astrometry_net: Option<WebSolveConfig>,
    /// Use the simulator's true pointing plus bounded noise as the primary solver. Requires
    /// the simulator; meant for development and tests.
    pub simulator: bool,
    /// Time limit in seconds for each solver attempt.
    pub timeout_secs: NonZeroU32,
}

impl Default for PlateSolveConfig {
    fn default() -> Self {
        Self {
            arcsec: None,
            arcsec_database: None,
            skyshot: None,
            astap: None,
            solve_field: None,
            platesolve2: None,
            platesolve3: None,
            asps: None,
            astrometry_net: None,
            simulator: false,
            timeout_secs: const { NonZeroU32::new(120).expect("nonzero solver timeout") },
        }
    }
}

/// Overrides for Skyshot. Without this section the daemon uses the Skyshot engine linked into
/// it with the index installed on request under `<data>/solvers/skyshot-*`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct SkyshotConfig {
    /// Absolute path to an external Skyshot CLI executable, used instead of the linked engine.
    pub executable: Option<PathBuf>,
    /// Absolute path to an extracted Skyshot index, used instead of the managed packages.
    pub index: Option<PathBuf>,
    /// Alternative HTTP(S) folder with the pinned index release (`release.json` and the
    /// archives), e.g. a local mirror. Archives are still checked against the pinned SHA-256.
    pub mirror: Option<String>,
}

/// Configuration for the opt-in web solver.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct WebSolveConfig {
    /// HTTPS service root.
    pub base_url: String,
    /// Environment variable holding the API key.
    pub api_key_env: String,
    /// Allows the provider to upload image data.
    pub allow_upload: bool,
}

impl Default for WebSolveConfig {
    fn default() -> Self {
        Self {
            base_url: "https://nova.astrometry.net".into(),
            api_key_env: "ASTROMETRY_NET_API_KEY".into(),
            allow_upload: false,
        }
    }
}

impl ApiConfig {
    /// The port to pass to `instance::acquire` as the explicit port.
    #[must_use]
    pub fn explicit_port(&self) -> Option<u16> {
        self.port_explicit.then_some(self.port)
    }
}

/// CORS settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct CorsConfig {
    /// Allowed origins (empty = CORS disabled).
    pub allowed_origins: Vec<String>,
}

/// TLS certificate and key files.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TlsConfig {
    /// PEM certificate chain.
    pub cert: PathBuf,
    /// PEM private key.
    pub key: PathBuf,
}

/// Authentication and network policy.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
#[allow(clippy::struct_excessive_bools)] // Independent switches of a TOML section.
pub struct SecurityConfig {
    /// Listen addresses.
    pub bind: Vec<IpAddr>,
    /// Loopback peers need no token.
    pub trust_loopback: bool,
    /// Allowed client networks (empty = any).
    pub allow_from: Vec<ipnet::IpNet>,
    /// Cap every principal to read-only.
    pub read_only: bool,
    /// Permit admin clients to shut down and restart this computer through the OS policy. Without
    /// a value `ferroskyd` permits it, except with `--sim`; a core started by another program,
    /// such as a test, never does.
    #[serde(alias = "allowHostPower")]
    pub allow_host_power: Option<bool>,
    /// Permit admin clients to set the host clock through the OS policy (Linux timedate1).
    /// Without it a time sync only installs a daemon clock offset.
    #[serde(alias = "allowHostClock")]
    pub allow_host_clock: bool,
    /// Lifetime in days of tokens created by pairing (`None` = no expiry, the default).
    #[serde(alias = "pairedTokenExpiryDays")]
    pub paired_token_expiry_days: Option<u32>,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            bind: vec![IpAddr::V4(Ipv4Addr::UNSPECIFIED)],
            trust_loopback: true,
            allow_from: Vec::new(),
            read_only: false,
            allow_host_power: None,
            allow_host_clock: false,
            paired_token_expiry_days: None,
        }
    }
}

/// Directory overrides.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PathsConfig {
    /// Data root override.
    pub data_dir: Option<PathBuf>,
    /// Images root override (an `<instance>/` subdirectory is still appended).
    pub images_dir: Option<PathBuf>,
    /// Mount point of a USB drive that takes the pictures while it is attached. The Linux service
    /// uses `/media/ferrosky/usb` without it.
    pub drive_dir: Option<PathBuf>,
    /// Shared claim runtime for daemons running under different service modes or users.
    pub claim_runtime_dir: Option<PathBuf>,
}

/// Logging settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct LogConfig {
    /// `EnvFilter` directive or plain level (default `info`).
    pub level: Option<String>,
    /// JSON console output.
    pub json: bool,
}

/// Load the daemon configuration; a missing path or file yields the product defaults.
/// Unknown keys are errors.
///
/// Product defaults differ from [`DaemonConfig::default`] (which tests use) in device
/// discovery: without an `[alpaca]` section the daemon searches the network for Alpaca
/// servers, and without an `[ascom]` section it lists the local ASCOM drivers on Windows,
/// so equipment shows up without manual setup. Explicit sections always win.
pub fn load(path: Option<&Path>) -> anyhow::Result<DaemonConfig> {
    load_with_defaults(path, false)
}

/// Load a service configuration. A missing file enables local mDNS discovery.
pub fn load_service(path: Option<&Path>) -> anyhow::Result<DaemonConfig> {
    load_with_defaults(path, true)
}

fn load_with_defaults(path: Option<&Path>, service: bool) -> anyhow::Result<DaemonConfig> {
    let fresh = || {
        let mut cfg = DaemonConfig::default();
        cfg.api.mdns.enabled = service;
        with_product_defaults(cfg, None)
    };
    let Some(path) = path else {
        return Ok(fresh());
    };
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(fresh());
        }
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let raw: toml::Table =
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    let explicit = raw
        .get("api")
        .and_then(|a| a.as_table())
        .is_some_and(|a| a.contains_key("port"));
    let mut cfg: DaemonConfig =
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
    cfg.api.port_explicit = explicit;
    cfg.api.mdns_disabled = raw
        .get("api")
        .and_then(|api| api.get("mdns"))
        .and_then(|mdns| mdns.get("enabled"))
        .and_then(toml::Value::as_bool)
        == Some(false);
    if let Some(root) = &mut cfg.api.static_dir {
        anyhow::ensure!(
            !root.as_os_str().is_empty(),
            "api.staticDir cannot be empty"
        );
        let base = std::path::absolute(path)?;
        *root = base
            .parent()
            .context("missing configuration directory")?
            .join(&*root);
    }
    Ok(with_product_defaults(cfg, Some(&raw)))
}

/// Turns on Alpaca network discovery, ASCOM driver discovery (Windows) and an ASTAP found at
/// its standard installation path, unless the file configures those sections itself.
fn with_product_defaults(mut cfg: DaemonConfig, raw: Option<&toml::Table>) -> DaemonConfig {
    let has = |section: &str| raw.is_some_and(|raw| raw.contains_key(section));
    if !has("alpaca") {
        cfg.alpaca = Some(ferrosky_dev_alpaca::AlpacaConfig::default());
    }
    if !has("ascom") {
        cfg.ascom.enabled = cfg!(windows);
    }
    if !has("platesolve")
        && let Some(astap) = installed_astap()
    {
        cfg.platesolve = Some(PlateSolveConfig {
            astap: Some(astap),
            ..PlateSolveConfig::default()
        });
    }
    cfg
}

/// ASTAP at its standard installation path, if present.
fn installed_astap() -> Option<PathBuf> {
    let candidates: &[&str] = if cfg!(windows) {
        &[
            r"C:\Program Files\astap\astap.exe",
            r"C:\Program Files (x86)\astap\astap.exe",
        ]
    } else if cfg!(target_os = "macos") {
        &["/Applications/ASTAP.app/Contents/MacOS/astap"]
    } else {
        &["/usr/bin/astap", "/usr/local/bin/astap", "/opt/astap/astap"]
    };
    candidates
        .iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fresh_service_is_discoverable_and_existing_configuration_keeps_its_choice() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ferroskyd.toml");
        assert!(load_service(Some(&file)).unwrap().api.mdns.enabled);
        assert!(!load(Some(&file)).unwrap().api.mdns.enabled);
        assert!(!load(Some(&file)).unwrap().api.mdns_disabled);
        std::fs::write(&file, "[api.mdns]\nenabled = false\n").unwrap();
        assert!(!load_service(Some(&file)).unwrap().api.mdns.enabled);
        assert!(load(Some(&file)).unwrap().api.mdns_disabled);
    }

    #[test]
    fn defaults() {
        let c = load(None).unwrap();
        assert_eq!(c.api.port, 7420);
        assert!(c.api.explicit_port().is_none());
        assert!(c.security.trust_loopback);
        assert!(c.indi.is_none());
        assert_eq!(
            c.platesolve.as_ref().and_then(|p| p.astap.clone()),
            installed_astap()
        );
        assert_eq!(c.security.bind, vec![IpAddr::V4(Ipv4Addr::UNSPECIFIED)]);
        assert_eq!(c.security.allow_from.len(), 0);
        let missing = load(Some(Path::new("/definitely/not/here.toml"))).unwrap();
        assert_eq!(missing, c);
    }

    #[test]
    fn discovery_is_on_by_default_and_explicit_sections_win() {
        let c = load(None).unwrap();
        assert!(c.alpaca.as_ref().is_some_and(|a| a.discover));
        assert_eq!(c.ascom.enabled, cfg!(windows));

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ferroskyd.toml");
        std::fs::write(
            &path,
            "[alpaca]
discover = false
[ascom]
enabled = false
",
        )
        .unwrap();
        let c = load(Some(&path)).unwrap();
        assert!(c.alpaca.as_ref().is_some_and(|a| !a.discover));
        assert!(!c.ascom.enabled);

        std::fs::write(
            &path,
            "[api]
port = 7421
",
        )
        .unwrap();
        let c = load(Some(&path)).unwrap();
        assert!(c.alpaca.as_ref().is_some_and(|a| a.discover));
        assert_eq!(c.ascom.enabled, cfg!(windows));
        assert_eq!(
            c.platesolve.as_ref().and_then(|p| p.astap.clone()),
            installed_astap()
        );
    }

    #[test]
    fn parses_and_tracks_explicit_port() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("c.toml");
        std::fs::write(
            &p,
            "[api]\nport = 8000\n[api.cors]\nallowed_origins=[\"http://a\"]\n[security]\nallow_from=[\"10.0.0.0/8\"]\nread_only=true\n[log]\njson=true\n[indi]\nserver=\"127.0.0.1:7625\"\n",
        )
        .unwrap();
        let c = load(Some(&p)).unwrap();
        assert_eq!(c.api.explicit_port(), Some(8000));
        assert_eq!(c.api.cors.allowed_origins, vec!["http://a"]);
        assert_eq!(c.security.allow_from.len(), 1);
        assert!(c.security.read_only && c.log.json);
        assert_eq!(c.indi.unwrap().server.port(), 7625);
    }

    #[test]
    fn web_root_is_explicit_and_relative_to_configuration() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("test.toml");
        assert!(load(Some(&file)).unwrap().api.static_dir.is_none());
        for key in ["staticDir", "static_dir"] {
            std::fs::write(&file, format!("[api]\n{key} = 'www'")).unwrap();
            assert_eq!(
                load(Some(&file)).unwrap().api.static_dir,
                Some(d.path().join("www"))
            );
        }
        std::fs::write(&file, "[api]\nstaticDir = ''").unwrap();
        assert!(load(Some(&file)).is_err());
    }

    #[test]
    fn unknown_keys_rejected() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("c.toml");
        std::fs::write(&p, "[api]\nprot = 1\n").unwrap();
        assert!(load(Some(&p)).is_err());
        std::fs::write(&p, "bogus = 1\n").unwrap();
        assert!(load(Some(&p)).is_err());
    }

    #[test]
    fn plate_solver_settings_are_optional_and_reject_zero_timeout() {
        let empty: DaemonConfig = toml::from_str("[platesolve]").unwrap();
        assert_eq!(empty.platesolve, Some(PlateSolveConfig::default()));
        let settings: DaemonConfig =
            toml::from_str("[platesolve]\nastap = '/opt/astap/astap'\ntimeout_secs = 75\n")
                .unwrap();
        let settings = settings.platesolve.unwrap();
        assert_eq!(settings.astap, Some(PathBuf::from("/opt/astap/astap")));
        assert_eq!(settings.timeout_secs.get(), 75);
        assert!(toml::from_str::<DaemonConfig>("[platesolve]\ntimeout_secs = 0").is_err());
    }

    #[test]
    fn sequence_commands_are_absent_by_default_and_opt_in_by_alias() {
        assert!(DaemonConfig::default().sequence_commands.is_empty());
        let configured: DaemonConfig = toml::from_str(
            "[sequence_commands.prepare]\nexecutable = '/observatory/prepare'\nargs = ['--quiet']",
        )
        .unwrap();
        let command = &configured.sequence_commands["prepare"];
        assert_eq!(command.executable, PathBuf::from("/observatory/prepare"));
        assert_eq!(command.args, ["--quiet"]);
    }

    #[test]
    fn vendor_libraries_are_isolated_unless_switched_off() {
        assert!(DaemonConfig::default().drivers.isolate);
        let empty: DaemonConfig = toml::from_str("[drivers]").unwrap();
        assert!(empty.drivers.isolate);
        let off: DaemonConfig = toml::from_str("[drivers]\nisolate = false").unwrap();
        assert!(!off.drivers.isolate);
    }

    #[test]
    fn plugin_settings_default_and_aliases() {
        let d = DaemonConfig::default();
        assert_eq!(d.plugins.frame_slots, 8);
        assert!(d.plugins.catalog_url.is_none());
        let c: DaemonConfig = toml::from_str(
            "[plugins]\ncatalogUrl = 'https://example.org/index.json'\nframeSlots = 4\n",
        )
        .unwrap();
        assert_eq!(
            c.plugins.catalog_url.as_deref(),
            Some("https://example.org/index.json")
        );
        assert_eq!(c.plugins.frame_slots, 4);
    }
}
