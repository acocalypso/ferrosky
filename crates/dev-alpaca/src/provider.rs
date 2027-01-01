// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Discovery and actor creation for the Alpaca equipment backend.

use crate::{
    camera::Camera,
    device::Device,
    discovery,
    mount::Mount,
    optics::{FilterWheel, Focuser},
    panels::{FlatDevice, Switch},
    positioning::{Dome, Rotator},
    sensors,
    transport::{AlpacaClient, ConfiguredDevice, DeviceAddress, Endpoint},
};
use ferrosky_ascom_model::{AscomError, DeviceType};
use ferrosky_core::{
    error::{DeviceError, DeviceResult, ErrorKind},
    kind::DeviceKind,
};
use ferrosky_equipment::{
    ActorCtx, AnyHandle, DeviceDescriptor, DeviceProvider, spawn_camera, spawn_dome,
    spawn_filter_wheel, spawn_flat_device, spawn_focuser, spawn_mount, spawn_rotator,
    spawn_safety_monitor, spawn_switch, spawn_weather,
};
use futures::{StreamExt as _, future::BoxFuture};
use parking_lot::{Mutex, RwLock};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

/// Configuration of Alpaca discovery and explicitly configured servers.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AlpacaConfig {
    /// Use Alpaca IPv4 broadcast discovery.
    pub discover: bool,
    /// HTTP(S) base URLs of servers to use directly. `<server>/api/v1/<class>/<number>` names one
    /// device of a server that does not list its devices.
    pub direct: Vec<String>,
    /// HTTP timeout in milliseconds, including the response body. Images and slow commands get
    /// at least 100 seconds.
    pub timeout_ms: u64,
}

impl Default for AlpacaConfig {
    fn default() -> Self {
        Self {
            discover: true,
            direct: Vec::new(),
            timeout_ms: 5000,
        }
    }
}

/// How long a scan waits for the answers of Alpaca servers. A device on Wi-Fi may need some
/// hundred milliseconds.
const DISCOVERY_WINDOW: Duration = Duration::from_millis(800);

/// Longest wait for the device list of one server. It is shorter than the time limit of a whole
/// scan (5 seconds), so a server that hangs does not hide the devices of the others.
const LIST_TIMEOUT: Duration = Duration::from_secs(3);

/// Provider for network-connected ASCOM Alpaca devices.
pub struct AlpacaProvider {
    client: AlpacaClient,
    discover: bool,
    endpoints: Vec<Endpoint>,
    profile_endpoints: Option<Box<dyn Fn() -> Vec<Endpoint> + Send + Sync>>,
    known: RwLock<HashMap<String, DeviceAddress>>,
    /// Unlisted interface-address aliases of listed loopback devices, by alias ID.
    aliases: RwLock<HashMap<String, Alias>>,
    /// Interface-address endpoints seen answering like a loopback endpoint (alias to
    /// loopback), so a scan in which the loopback query fails keeps the loopback IDs.
    local_aliases: Mutex<HashMap<Endpoint, Endpoint>>,
}

/// A device ID that stays resolvable without being listed (see [`fold_local_aliases`]).
#[derive(Clone, Debug)]
struct Alias {
    name: String,
    address: DeviceAddress,
    /// The ID under which the device is listed; also the claim key.
    canonical: String,
}

impl AlpacaProvider {
    /// Validate backend configuration without contacting devices.
    pub fn new(config: &AlpacaConfig) -> DeviceResult<Self> {
        let endpoints = config
            .direct
            .iter()
            .map(|server| Endpoint::parse(server))
            .collect::<DeviceResult<_>>()?;
        let timeout = Duration::from_millis(config.timeout_ms);
        if timeout.is_zero() {
            return Err(DeviceError::invalid("Alpaca timeout must be positive"));
        }
        Ok(Self {
            client: AlpacaClient::new(
                std::process::id(),
                timeout.min(Duration::from_secs(2)),
                timeout,
            )?,
            discover: config.discover,
            endpoints,
            profile_endpoints: None,
            known: RwLock::new(HashMap::new()),
            aliases: RwLock::new(HashMap::new()),
            local_aliases: Mutex::new(HashMap::new()),
        })
    }

    /// Read the current profile's manually configured endpoints on each rescan.
    #[must_use]
    pub fn with_profile_endpoints(
        mut self,
        endpoints: impl Fn() -> Vec<Endpoint> + Send + Sync + 'static,
    ) -> Self {
        self.profile_endpoints = Some(Box::new(endpoints));
        self
    }

    async fn scan(&self, kind: DeviceKind) -> DeviceResult<Vec<DeviceDescriptor>> {
        let Some(device_type) = DeviceType::for_slot(kind) else {
            return Ok(Vec::new());
        };
        let cancel = CancellationToken::new();
        let mut configured = self.endpoints.clone();
        if let Some(endpoints) = &self.profile_endpoints {
            configured.extend(endpoints());
        }
        let mut servers = Vec::new();
        let mut single = Vec::new();
        for endpoint in configured {
            match DeviceAddress::from_endpoint(&endpoint) {
                Some(device) => single.push(device),
                None => servers.push(endpoint),
            }
        }
        let alone = servers.is_empty() && single.is_empty();
        let direct: HashSet<_> = servers.iter().cloned().collect();
        if self.discover {
            match discovery::discover_ipv4(
                Ipv4Addr::UNSPECIFIED,
                &discovery::destinations().await,
                DISCOVERY_WINDOW,
                &cancel,
            )
            .await
            {
                Ok(found) => servers.extend(
                    found
                        .into_iter()
                        .filter_map(|addr| Endpoint::from_socket(addr).ok()),
                ),
                Err(error) if alone => return Err(error),
                Err(_) => {}
            }
        }
        servers.sort_by(|left, right| left.url().as_str().cmp(right.url().as_str()));
        servers.dedup();
        let listed = futures::stream::iter(servers)
            .map(|endpoint| {
                let cancel = &cancel;
                async move {
                    let devices = tokio::time::timeout(
                        LIST_TIMEOUT,
                        self.client.configured_devices(&endpoint, cancel),
                    )
                    .await
                    .unwrap_or_else(|_| {
                        Err(DeviceError::new(
                            ErrorKind::Timeout,
                            "Alpaca server did not list its devices in time",
                        ))
                    });
                    if let Err(error) = &devices {
                        tracing::info!(server = %endpoint.url(), %error, "no Alpaca device list");
                    }
                    (endpoint, devices)
                }
            })
            .buffered(8)
            .collect::<Vec<_>>();
        // At the same time: both waits together would take longer than a whole scan may.
        let named = futures::stream::iter(single)
            .filter(|device| std::future::ready(device.device_type == device_type))
            .map(|device| self.single_device(device, &cancel))
            .buffered(8)
            .collect::<Vec<_>>();
        let (result, mut named) = futures::join!(listed, named);
        // A server that does list its devices knows more about them.
        named.retain(|(device, _)| !lists(&result, device));
        let mut listings: Vec<_> = if self.discover {
            let local = local_addresses(&result).await;
            fold_local_aliases(
                result,
                &direct,
                |ip| local.contains(&ip),
                &mut self.local_aliases.lock(),
            )
        } else {
            result.into_iter().map(Listing::plain).collect()
        };
        listings.extend(
            named
                .into_iter()
                .map(|(device, answer)| Listing::plain((device.endpoint, answer))),
        );
        self.record(kind, device_type, listings)
    }

    /// Ask a device that was configured by its number for its name.
    async fn single_device(
        &self,
        device: DeviceAddress,
        cancel: &CancellationToken,
    ) -> (DeviceAddress, DeviceResult<Vec<ConfiguredDevice>>) {
        let name = tokio::time::timeout(
            LIST_TIMEOUT,
            self.client.get::<String>(&device, "name", &[], cancel),
        )
        .await
        .unwrap_or_else(|_| {
            Err(DeviceError::new(
                ErrorKind::Timeout,
                "Alpaca device did not answer in time",
            ))
        });
        let type_name = device.device_type.name();
        let name = match name {
            Ok(name) if !name.trim().is_empty() => Ok(name),
            // Some drivers tell their name only when they are connected.
            Err(error) if !answered(&error) => Err(error),
            _ => Ok(format!("{type_name} {}", device.number)),
        };
        if let Err(error) = &name {
            tracing::info!(server = %device.endpoint.url(), %error, "no Alpaca device");
        }
        let found = name.map(|name| {
            vec![ConfiguredDevice {
                name,
                type_name: type_name.to_owned(),
                number: device.number,
                unique_id: None,
            }]
        });
        (device, found)
    }

    /// Turn the answers of one scan into the listed descriptors and remember how to reach
    /// every listed or alias ID.
    fn record<E>(
        &self,
        kind: DeviceKind,
        device_type: DeviceType,
        listings: Vec<Listing<ConfiguredDevice, E>>,
    ) -> Result<Vec<DeviceDescriptor>, E> {
        let mut first_error = None;
        let mut observed = listings.is_empty();
        let mut found = BTreeMap::new();
        let mut hidden = Vec::new();
        for listing in listings {
            match listing.devices {
                Ok(devices) => {
                    observed = true;
                    for configured in devices
                        .iter()
                        .filter(|device| device.device_type() == Some(device_type))
                    {
                        let address = DeviceAddress {
                            endpoint: listing.address.clone(),
                            device_type,
                            number: configured.number,
                        };
                        if listing.listed {
                            let id = device_id(&listing.identity, device_type, configured);
                            let descriptor =
                                DeviceDescriptor::new(id, &configured.name, "alpaca", kind);
                            found
                                .entry(descriptor.id.clone())
                                .or_insert((descriptor, address.clone()));
                        }
                        if let Some(canonical) = &listing.canonical {
                            let alias = device_id(&listing.address, device_type, configured);
                            let canonical = device_id(canonical, device_type, configured);
                            if alias != canonical {
                                hidden.push((
                                    alias,
                                    Alias {
                                        name: configured.name.clone(),
                                        address,
                                        canonical,
                                    },
                                ));
                            }
                        }
                    }
                }
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        if !observed && let Some(error) = first_error {
            return Err(error);
        }
        let mut aliases = self.aliases.write();
        aliases.retain(|_, alias| alias.address.device_type != device_type);
        aliases.extend(hidden.into_iter().filter(|(id, _)| !found.contains_key(id)));
        drop(aliases);
        let mut known = self.known.write();
        known.retain(|_, address| address.device_type != device_type);
        let mut names = HashMap::<String, usize>::new();
        for (descriptor, _) in found.values() {
            *names.entry(descriptor.name.clone()).or_default() += 1;
        }
        Ok(found
            .into_values()
            .map(|(mut descriptor, address)| {
                // Devices of the same name can only be told apart by their address.
                if names.get(&descriptor.name).is_some_and(|count| *count > 1) {
                    descriptor.display_name = format!(
                        "{} ({} #{})",
                        descriptor.name,
                        host_port(&address.endpoint),
                        address.number
                    );
                }
                known.insert(descriptor.id.clone(), address);
                descriptor
            })
            .collect())
    }

    /// The address of a listed or alias ID from the latest scan.
    fn address_of(&self, id: &str) -> Option<DeviceAddress> {
        self.known.read().get(id).cloned().or_else(|| {
            self.aliases
                .read()
                .get(id)
                .map(|alias| alias.address.clone())
        })
    }
}

/// Whether the server of `device` lists it.
fn lists<E>(
    answers: &[(Endpoint, Result<Vec<ConfiguredDevice>, E>)],
    device: &DeviceAddress,
) -> bool {
    answers.iter().any(|(endpoint, devices)| {
        *endpoint == device.endpoint
            && devices.as_ref().is_ok_and(|devices| {
                devices.iter().any(|listed| {
                    listed.device_type() == Some(device.device_type)
                        && listed.number == device.number
                })
            })
    })
}

/// Whether the error came from the driver, so that the device is there.
fn answered(error: &DeviceError) -> bool {
    error.kind != ErrorKind::InvalidArgument
        && std::error::Error::source(error)
            .and_then(|source| source.downcast_ref::<AscomError>())
            .is_some()
}

/// Host and port of an endpoint, for display.
fn host_port(endpoint: &Endpoint) -> String {
    let url = endpoint.url();
    let host = url.host_str().unwrap_or_default();
    url.port()
        .map_or_else(|| host.to_owned(), |port| format!("{host}:{port}"))
}

/// Literal IP address and port of an endpoint URL.
fn ip_port(endpoint: &Endpoint) -> Option<(IpAddr, u16)> {
    let url = endpoint.url();
    let ip = url
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse()
        .ok()?;
    Some((ip, url.port_or_known_default()?))
}

/// The non-loopback endpoint addresses that belong to this host. Binding a socket to an
/// address only succeeds for the host's own interface addresses.
async fn local_addresses<T>(results: &[(Endpoint, T)]) -> HashSet<IpAddr> {
    let mut local = HashSet::new();
    for (endpoint, _) in results {
        if let Some((ip, _)) = ip_port(endpoint)
            && !ip.is_loopback()
            && !ip.is_unspecified()
            && !local.contains(&ip)
            && tokio::net::UdpSocket::bind(SocketAddr::new(ip, 0))
                .await
                .is_ok()
        {
            local.insert(ip);
        }
    }
    local
}

/// How one answering server appears in a scan.
struct Listing<T, E> {
    /// Endpoint whose URL forms the listed device IDs (devices without a UUID `UniqueID`).
    identity: Endpoint,
    /// Endpoint through which the devices are reached.
    address: Endpoint,
    /// The loopback endpoint an interface-address alias folds into.
    canonical: Option<Endpoint>,
    /// Listed in the discovery results; otherwise only kept resolvable under its alias IDs.
    listed: bool,
    devices: Result<Vec<T>, E>,
}

impl<T, E> Listing<T, E> {
    fn plain((endpoint, devices): (Endpoint, Result<Vec<T>, E>)) -> Self {
        Self {
            identity: endpoint.clone(),
            address: endpoint,
            canonical: None,
            listed: true,
            devices,
        }
    }
}

/// What [`fold_local_aliases`] does with one answer.
enum Fold {
    Plain,
    /// Unlisted alias of the loopback endpoint that answered alike.
    Hidden(Endpoint),
    /// Listed under the remembered loopback endpoint, which did not answer in this scan.
    AsLoopback(Endpoint),
}

/// The standard scan queries both the LAN broadcast and `127.0.0.1`, so a server on this host
/// answers twice: from loopback and from one of the host's interface addresses. Servers whose
/// `UniqueID` is not a UUID (the ASCOM Sky Simulator) would then be listed twice.
///
/// - The discovered interface-address alias is not listed when the loopback endpoint on the
///   same scheme, port and base path answered with the same device list. Its IDs stay
///   resolvable (a profile may have saved them) and claim the loopback ID.
/// - The pair is remembered in `remembered`: when the loopback query fails in a later scan, the
///   alias answers are listed under the loopback IDs, so the IDs do not flap between scans.
/// - A loopback answer with a different device list ends the pairing.
/// - Direct URLs are explicit selections and are never folded.
fn fold_local_aliases<T: PartialEq, E>(
    results: Vec<(Endpoint, Result<Vec<T>, E>)>,
    direct: &HashSet<Endpoint>,
    is_local: impl Fn(IpAddr) -> bool,
    remembered: &mut HashMap<Endpoint, Endpoint>,
) -> Vec<Listing<T, E>> {
    let fold = |index: usize, remembered: &mut HashMap<Endpoint, Endpoint>| {
        let (endpoint, Ok(devices)) = &results[index] else {
            return Fold::Plain;
        };
        let Some((ip, port)) = ip_port(endpoint) else {
            return Fold::Plain;
        };
        if ip.is_loopback() || direct.contains(endpoint) || !is_local(ip) {
            return Fold::Plain;
        }
        let twin = results.iter().find(|(other, _)| {
            ip_port(other)
                .is_some_and(|(other_ip, other_port)| other_ip.is_loopback() && other_port == port)
                && other.url().scheme() == endpoint.url().scheme()
                && other.url().path() == endpoint.url().path()
        });
        match twin {
            Some((loopback, Ok(other))) if other == devices => {
                remembered.insert(endpoint.clone(), loopback.clone());
                Fold::Hidden(loopback.clone())
            }
            Some((_, Ok(_))) => {
                remembered.remove(endpoint);
                Fold::Plain
            }
            _ => remembered
                .get(endpoint)
                .map_or(Fold::Plain, |loopback| Fold::AsLoopback(loopback.clone())),
        }
    };
    let folds: Vec<Fold> = (0..results.len())
        .map(|index| fold(index, remembered))
        .collect();
    results
        .into_iter()
        .zip(folds)
        .map(|(entry, fold)| {
            let mut listing = Listing::plain(entry);
            match fold {
                Fold::Plain => {}
                Fold::Hidden(loopback) => {
                    listing.canonical = Some(loopback);
                    listing.listed = false;
                }
                Fold::AsLoopback(loopback) => {
                    listing.identity = loopback.clone();
                    listing.canonical = Some(loopback);
                }
            }
            listing
        })
        .collect()
}

/// `alpaca:<UUID>` for a UUID `UniqueID`, else `alpaca:<server URL>/<class>/<number>`.
fn device_id(server: &Endpoint, device_type: DeviceType, configured: &ConfiguredDevice) -> String {
    let stable_id = configured
        .unique_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id).ok())
        .filter(|id| !id.is_nil());
    let identity = stable_id.map_or_else(
        || {
            format!(
                "{}/{}/{}",
                server.url().as_str().trim_end_matches('/'),
                device_type.alpaca_path(),
                configured.number
            )
        },
        |id| id.to_string(),
    );
    format!("alpaca:{identity}")
}

impl DeviceProvider for AlpacaProvider {
    fn backend(&self) -> &'static str {
        "alpaca"
    }

    fn discover(&self, kind: DeviceKind) -> BoxFuture<'_, DeviceResult<Vec<DeviceDescriptor>>> {
        Box::pin(self.scan(kind))
    }

    fn claim_key(&self, descriptor: &DeviceDescriptor) -> Option<String> {
        let canonical = self
            .aliases
            .read()
            .get(&descriptor.id)
            .map(|alias| alias.canonical.clone());
        Some(canonical.unwrap_or_else(|| descriptor.id.clone()))
    }

    fn resolve(&self, kind: DeviceKind, id: &str) -> Option<DeviceDescriptor> {
        let device_type = DeviceType::for_slot(kind)?;
        self.aliases
            .read()
            .get(id)
            .filter(|alias| alias.address.device_type == device_type)
            .map(|alias| DeviceDescriptor::new(id, &alias.name, "alpaca", kind))
    }

    fn open(&self, ctx: ActorCtx) -> BoxFuture<'_, DeviceResult<AnyHandle>> {
        Box::pin(async move {
            let address = self.address_of(&ctx.descriptor.id).ok_or_else(|| {
                DeviceError::new(
                    ErrorKind::NotFound,
                    "Alpaca device is not in discovery results",
                )
            })?;
            let driver = Device::new(self.client.clone(), address, ctx.shutdown.clone());
            match ctx.kind {
                DeviceKind::Camera | DeviceKind::GuideCamera => {
                    Ok(spawn_camera(Camera::new(driver), ctx).into())
                }
                DeviceKind::Mount => {
                    Ok(spawn_mount(Mount::new(driver, ctx.clock.clone()), ctx).into())
                }
                DeviceKind::Focuser => Ok(spawn_focuser(Focuser::new(driver), ctx).into()),
                DeviceKind::FilterWheel => {
                    Ok(spawn_filter_wheel(FilterWheel::new(driver), ctx).into())
                }
                DeviceKind::Rotator => Ok(spawn_rotator(Rotator::new(driver), ctx).into()),
                DeviceKind::Dome => Ok(spawn_dome(Dome::new(driver), ctx).into()),
                DeviceKind::FlatDevice => {
                    Ok(spawn_flat_device(FlatDevice::new(driver), ctx).into())
                }
                DeviceKind::Switch => Ok(spawn_switch(Switch::new(driver), ctx).into()),
                DeviceKind::Weather => Ok(spawn_weather(sensors::Weather::new(driver), ctx).into()),
                DeviceKind::SafetyMonitor => {
                    Ok(spawn_safety_monitor(sensors::SafetyMonitor::new(driver), ctx).into())
                }
                DeviceKind::Guider => Err(DeviceError::not_supported("Alpaca guider")),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Answers = Vec<(Endpoint, Result<Vec<ConfiguredDevice>, ()>)>;

    const LOOPBACK: &str = "http://127.0.0.1:11111";
    const LAN: &str = "http://192.168.0.31:11111";
    /// ID of the Sky Simulator mount as an older profile saved it (LAN alias).
    const LAN_MOUNT_ID: &str = "alpaca:http://192.168.0.31:11111/telescope/0";
    const LOOPBACK_MOUNT_ID: &str = "alpaca:http://127.0.0.1:11111/telescope/0";

    fn endpoint(url: &str) -> Endpoint {
        Endpoint::parse(url).unwrap()
    }

    fn lan_ip() -> IpAddr {
        "192.168.0.31".parse().unwrap()
    }

    fn device(name: &str) -> ConfiguredDevice {
        ConfiguredDevice {
            name: name.to_owned(),
            type_name: "Camera".to_owned(),
            number: 0,
            unique_id: Some("camera_sky_simulator_unique-id".to_owned()),
        }
    }

    fn telescope() -> ConfiguredDevice {
        ConfiguredDevice {
            name: "Sky Simulator".to_owned(),
            type_name: "Telescope".to_owned(),
            number: 0,
            unique_id: Some("not-a-uuid".to_owned()),
        }
    }

    fn fold(answers: Answers) -> Vec<Listing<ConfiguredDevice, ()>> {
        fold_local_aliases(
            answers,
            &HashSet::new(),
            |ip| ip == lan_ip(),
            &mut HashMap::new(),
        )
    }

    fn listed(listings: &[Listing<ConfiguredDevice, ()>]) -> Vec<String> {
        listings
            .iter()
            .filter(|listing| listing.listed && listing.devices.is_ok())
            .map(|listing| listing.identity.url().to_string())
            .collect()
    }

    fn provider() -> AlpacaProvider {
        AlpacaProvider::new(&AlpacaConfig::default()).unwrap()
    }

    #[test]
    fn local_interface_alias_of_a_loopback_server_is_folded() {
        let listings = fold(vec![
            (endpoint(LOOPBACK), Ok(vec![device("Sky")])),
            (endpoint(LAN), Ok(vec![device("Sky")])),
            // Another host with the same server software stays listed.
            (
                endpoint("http://192.168.0.40:11111"),
                Ok(vec![device("Sky")]),
            ),
        ]);
        assert_eq!(
            listed(&listings),
            ["http://127.0.0.1:11111/", "http://192.168.0.40:11111/"]
        );
        let alias = listings.iter().find(|l| !l.listed).unwrap();
        assert_eq!(alias.address, endpoint(LAN));
        assert_eq!(alias.canonical, Some(endpoint(LOOPBACK)));
    }

    #[test]
    fn local_alias_is_kept_when_loopback_differs_or_failed() {
        let other_port: Answers = vec![
            (endpoint("http://127.0.0.1:32323"), Ok(vec![device("Sky")])),
            (endpoint(LAN), Ok(vec![device("Sky")])),
        ];
        assert_eq!(listed(&fold(other_port)).len(), 2);
        let other_path: Answers = vec![
            (
                endpoint("http://127.0.0.1:11111/sky"),
                Ok(vec![device("Sky")]),
            ),
            (endpoint(LAN), Ok(vec![device("Sky")])),
        ];
        assert_eq!(listed(&fold(other_path)).len(), 2);
        let other_devices: Answers = vec![
            (endpoint(LOOPBACK), Ok(vec![device("A")])),
            (endpoint(LAN), Ok(vec![device("B")])),
        ];
        assert_eq!(listed(&fold(other_devices)).len(), 2);
        // never paired before: a failed loopback query leaves the alias as it is
        let loopback_failed: Answers = vec![
            (endpoint(LOOPBACK), Err(())),
            (endpoint(LAN), Ok(vec![device("Sky")])),
        ];
        assert_eq!(listed(&fold(loopback_failed)), [format!("{LAN}/")]);
    }

    #[test]
    fn explicitly_configured_interface_endpoint_is_kept() {
        let endpoint_on_lan = endpoint(LAN);
        let results: Answers = vec![
            (endpoint(LOOPBACK), Ok(vec![device("Sky")])),
            (endpoint_on_lan.clone(), Ok(vec![device("Sky")])),
        ];
        let direct = HashSet::from([endpoint_on_lan]);
        let listings =
            fold_local_aliases(results, &direct, |ip| ip == lan_ip(), &mut HashMap::new());
        assert_eq!(listed(&listings).len(), 2);
    }

    #[test]
    fn a_failed_loopback_query_keeps_the_loopback_ids() {
        let mut remembered = HashMap::new();
        let both: Answers = vec![
            (endpoint(LOOPBACK), Ok(vec![device("Sky")])),
            (endpoint(LAN), Ok(vec![device("Sky")])),
        ];
        let first = fold_local_aliases(both, &HashSet::new(), |ip| ip == lan_ip(), &mut remembered);
        assert_eq!(listed(&first), [format!("{LOOPBACK}/")]);
        // the loopback query times out in the next scan: still listed under loopback
        let timed_out: Answers = vec![
            (endpoint(LOOPBACK), Err(())),
            (endpoint(LAN), Ok(vec![device("Sky")])),
        ];
        let second = fold_local_aliases(
            timed_out,
            &HashSet::new(),
            |ip| ip == lan_ip(),
            &mut remembered,
        );
        assert_eq!(listed(&second), [format!("{LOOPBACK}/")]);
        let substitute = second
            .iter()
            .find(|l| l.listed && l.devices.is_ok())
            .unwrap();
        assert_eq!(substitute.address, endpoint(LAN));
        // a different loopback answer ends the pairing
        let differs: Answers = vec![
            (endpoint(LOOPBACK), Ok(vec![device("Other")])),
            (endpoint(LAN), Ok(vec![device("Sky")])),
        ];
        fold_local_aliases(
            differs,
            &HashSet::new(),
            |ip| ip == lan_ip(),
            &mut remembered,
        );
        assert!(remembered.is_empty());
    }

    #[test]
    fn a_saved_lan_alias_id_still_opens_the_folded_device() {
        let provider = provider();
        let answers = || -> Answers {
            vec![
                (endpoint(LOOPBACK), Ok(vec![telescope()])),
                (endpoint(LAN), Ok(vec![telescope()])),
            ]
        };
        let mut remembered = HashMap::new();
        let listings = fold_local_aliases(
            answers(),
            &HashSet::new(),
            |ip| ip == lan_ip(),
            &mut remembered,
        );
        let found = provider
            .record(DeviceKind::Mount, DeviceType::Telescope, listings)
            .unwrap();
        let ids: Vec<&str> = found.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, [LOOPBACK_MOUNT_ID]);

        // the saved alias resolves, opens through the alias endpoint and claims the loopback ID
        let alias = provider.resolve(DeviceKind::Mount, LAN_MOUNT_ID).unwrap();
        assert_eq!(alias.id, LAN_MOUNT_ID);
        assert_eq!(alias.kind, DeviceKind::Mount);
        assert_eq!(alias.name, "Sky Simulator");
        assert_eq!(
            provider.claim_key(&alias).as_deref(),
            Some(LOOPBACK_MOUNT_ID)
        );
        assert_eq!(
            provider.address_of(LAN_MOUNT_ID).unwrap().endpoint,
            endpoint(LAN)
        );
        assert!(provider.resolve(DeviceKind::Camera, LAN_MOUNT_ID).is_none());
        assert!(
            provider
                .resolve(DeviceKind::Mount, LOOPBACK_MOUNT_ID)
                .is_none()
        );
        assert_eq!(
            provider.claim_key(&found[0]).as_deref(),
            Some(LOOPBACK_MOUNT_ID)
        );

        // a scan with a timed-out loopback query keeps both IDs stable
        let timed_out: Answers = vec![
            (endpoint(LOOPBACK), Err(())),
            (endpoint(LAN), Ok(vec![telescope()])),
        ];
        let listings = fold_local_aliases(
            timed_out,
            &HashSet::new(),
            |ip| ip == lan_ip(),
            &mut remembered,
        );
        let found = provider
            .record(DeviceKind::Mount, DeviceType::Telescope, listings)
            .unwrap();
        let ids: Vec<&str> = found.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, [LOOPBACK_MOUNT_ID]);
        assert_eq!(
            provider.address_of(LOOPBACK_MOUNT_ID).unwrap().endpoint,
            endpoint(LAN)
        );
        assert!(provider.resolve(DeviceKind::Mount, LAN_MOUNT_ID).is_some());
    }
}
