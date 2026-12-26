// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Planetarium clients (M14, T140): read the selected object, the observing site and, where the
//! program offers it, the field-of-view rotation from a running planetarium program.
//!
//! - [`stellarium`]: Stellarium's remote control plug-in over HTTP (default port 8090).
//! - [`cartes_du_ciel`], [`hnsky`], [`c2a`] and [`theskyx`]: one-shot TCP text protocols
//!   (default ports 3292, 7700, 5876 and 3040).
//!
//! All five are ports of NINA's `MyPlanetarium` classes. Coordinates in the answers are J2000;
//! Cartes du Ciel may answer in the equinox of date, which [`cartes_du_ciel`] converts with the
//! astrometry crate. Every exchange has a timeout of [`DEFAULT_TIMEOUT`].

pub mod c2a;
pub mod cartes_du_ciel;
mod error;
pub mod hnsky;
mod sexagesimal;
pub mod stellarium;
mod tcp;
pub mod theskyx;

pub use error::{Error, Result};

use ferrosky_core::clock::Clock;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// Timeout of one question to a planetarium.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// The supported planetarium programs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Stellarium with the remote control plug-in.
    Stellarium,
    /// Cartes du Ciel (`SkyChart`) over its TCP server.
    CartesDuCiel,
    /// `TheSkyX` over its TCP scripting server.
    TheSkyX,
    /// HNSKY.
    Hnsky,
    /// C2A.
    C2a,
}

impl Kind {
    /// Every supported program.
    pub const ALL: [Self; 5] = [
        Self::Stellarium,
        Self::CartesDuCiel,
        Self::TheSkyX,
        Self::Hnsky,
        Self::C2a,
    ];

    /// The default port of the program, as in NINA's `PlanetariumSettings`.
    #[must_use]
    pub const fn default_port(self) -> u16 {
        match self {
            Self::Stellarium => 8090,
            Self::CartesDuCiel => 3292,
            Self::TheSkyX => 3040,
            Self::Hnsky => 7700,
            Self::C2a => 5876,
        }
    }

    /// The program's name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Stellarium => "Stellarium",
            Self::CartesDuCiel => "Cartes du Ciel",
            Self::TheSkyX => "TheSkyX",
            Self::Hnsky => "HNSKY",
            Self::C2a => "C2A",
        }
    }
}

/// Where and how to reach one planetarium program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Program.
    pub kind: Kind,
    /// Host name or address.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// `TheSkyX` only: read the selected object instead of the chart centre.
    pub use_selected_object: bool,
    /// Timeout of one question.
    pub timeout: Duration,
}

impl Config {
    /// A configuration with the program's default port, `localhost` and the default timeout.
    #[must_use]
    pub fn local(kind: Kind) -> Self {
        Self {
            kind,
            host: "localhost".into(),
            port: kind.default_port(),
            use_selected_object: false,
            timeout: DEFAULT_TIMEOUT,
        }
    }
}

/// The selected object or the chart centre of a planetarium.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    /// Object name; `None` when the program names nothing (a chart centre).
    pub name: Option<String>,
    /// J2000 right ascension in degrees, `0..360`.
    pub ra_deg: f64,
    /// J2000 declination in degrees.
    pub dec_deg: f64,
}

/// The observing site configured in a planetarium.
#[derive(Clone, Debug, PartialEq)]
pub struct Site {
    /// Latitude in degrees, north positive.
    pub latitude_deg: f64,
    /// Longitude in degrees, east positive.
    pub longitude_deg: f64,
    /// Elevation in metres.
    pub elevation_m: f64,
}

/// A planetarium program.
pub trait Planetarium {
    /// The program's name.
    fn name(&self) -> &'static str;

    /// Whether [`Planetarium::rotation`] can ever return an angle.
    fn can_get_rotation(&self) -> bool;

    /// The selected object, or the chart centre where the program offers nothing else.
    ///
    /// # Errors
    /// [`Error::NoSelection`] when nothing is selected, and the transport errors.
    fn target(&self) -> impl Future<Output = Result<Target>> + Send;

    /// The configured observing site.
    ///
    /// # Errors
    /// The transport and parsing errors.
    fn site(&self) -> impl Future<Output = Result<Site>> + Send;

    /// The rotation of the field-of-view frame in degrees (`0..360`), or `None` when the
    /// program shows no such frame.
    ///
    /// # Errors
    /// [`Error::Unreachable`] and [`Error::Timeout`].
    fn rotation(&self) -> impl Future<Output = Result<Option<f64>>> + Send;
}

/// Any of the supported programs.
#[derive(Debug)]
pub enum Client {
    /// Stellarium.
    Stellarium(stellarium::Stellarium),
    /// Cartes du Ciel.
    CartesDuCiel(cartes_du_ciel::CartesDuCiel),
    /// `TheSkyX`.
    TheSkyX(theskyx::TheSkyX),
    /// HNSKY.
    Hnsky(hnsky::Hnsky),
    /// C2A.
    C2a(c2a::C2a),
}

impl Client {
    /// A client for `config.kind`. `clock` gives the time for the epoch conversion.
    #[must_use]
    pub fn new(config: &Config, clock: Arc<dyn Clock>) -> Self {
        match config.kind {
            Kind::Stellarium => Self::Stellarium(stellarium::Stellarium::new(config)),
            Kind::CartesDuCiel => {
                Self::CartesDuCiel(cartes_du_ciel::CartesDuCiel::new(config, clock))
            }
            Kind::TheSkyX => Self::TheSkyX(theskyx::TheSkyX::new(config)),
            Kind::Hnsky => Self::Hnsky(hnsky::Hnsky::new(config)),
            Kind::C2a => Self::C2a(c2a::C2a::new(config)),
        }
    }
}

macro_rules! delegate {
    ($self:ident, $inner:ident => $call:expr) => {
        match $self {
            Self::Stellarium($inner) => $call,
            Self::CartesDuCiel($inner) => $call,
            Self::TheSkyX($inner) => $call,
            Self::Hnsky($inner) => $call,
            Self::C2a($inner) => $call,
        }
    };
}

impl Planetarium for Client {
    fn name(&self) -> &'static str {
        delegate!(self, p => p.name())
    }

    fn can_get_rotation(&self) -> bool {
        delegate!(self, p => p.can_get_rotation())
    }

    async fn target(&self) -> Result<Target> {
        delegate!(self, p => p.target().await)
    }

    async fn site(&self) -> Result<Site> {
        delegate!(self, p => p.site().await)
    }

    async fn rotation(&self) -> Result<Option<f64>> {
        delegate!(self, p => p.rotation().await)
    }
}

/// Parse a decimal that may use a comma, as HNSKY and C2A answer in some locales.
pub(crate) fn parse_number(text: &str) -> Result<f64> {
    let value = text
        .trim()
        .replace(',', ".")
        .parse::<f64>()
        .map_err(|_| Error::bad(format!("`{}` is not a number", text.trim())))?;
    if value.is_finite() {
        Ok(value)
    } else {
        Err(Error::bad(format!(
            "`{}` is not a finite number",
            text.trim()
        )))
    }
}

/// A validated J2000 position.
pub(crate) fn j2000(name: Option<String>, ra_deg: f64, dec_deg: f64) -> Result<Target> {
    if !(0.0..=360.0).contains(&ra_deg) || !(-90.0..=90.0).contains(&dec_deg) {
        return Err(Error::bad(format!(
            "position {ra_deg} / {dec_deg} is out of range"
        )));
    }
    Ok(Target {
        name: name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()),
        ra_deg: if ra_deg >= 360.0 { 0.0 } else { ra_deg },
        dec_deg,
    })
}

/// A validated site.
pub(crate) fn site(latitude_deg: f64, longitude_deg: f64, elevation_m: f64) -> Result<Site> {
    if !(-90.0..=90.0).contains(&latitude_deg) || !(-180.0..=360.0).contains(&longitude_deg) {
        return Err(Error::bad(format!(
            "site {latitude_deg} / {longitude_deg} is out of range"
        )));
    }
    let longitude_deg = if longitude_deg > 180.0 {
        longitude_deg - 360.0
    } else {
        longitude_deg
    };
    Ok(Site {
        latitude_deg,
        longitude_deg,
        elevation_m,
    })
}
