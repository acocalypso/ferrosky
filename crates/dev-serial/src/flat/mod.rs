// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! Serial flat panels and the driver that runs their protocol on a device thread.

mod alnitak;
mod artesky;
mod flatmaster;
mod wanderer;

pub use wanderer::WandererCover;
pub(crate) use wanderer::probe as probe_wanderer;

use ferrosky_core::error::{DeviceError, DeviceResult, ErrorKind};
use ferrosky_equipment::{DeviceThread, FlatDeviceCaps, FlatDeviceDriver, FlatDeviceStatus};

use crate::link::{PortSettings, SerialLink, SerialPortLink};

/// Supported flat panel families.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FlatModel {
    /// Alnitak Flip-Flat, Flat-Man and Flip-Mask, and Geoptik panels with the Alnitak protocol.
    Alnitak,
    /// Artesky USB flat box.
    Artesky,
    /// Pegasus Astro `FlatMaster`.
    FlatMaster,
}

impl FlatModel {
    /// Every model.
    pub const ALL: [Self; 3] = [Self::Alnitak, Self::Artesky, Self::FlatMaster];

    /// Key used in device IDs.
    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Alnitak => "alnitak",
            Self::Artesky => "artesky",
            Self::FlatMaster => "flatmaster",
        }
    }

    /// Model for an ID key.
    #[must_use]
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|model| model.key() == key)
    }

    /// Display name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Alnitak => "Alnitak / Geoptik flat panel",
            Self::Artesky => "Artesky Flat Box",
            Self::FlatMaster => "Pegasus Astro FlatMaster",
        }
    }

    /// Whether a USB serial port with these identifiers belongs to this model (the WMI
    /// queries of the NINA SDKs: FTDI with an `A8` serial number for Alnitak, the Arduino
    /// Uno IDs for Artesky, FTDI FT230X with `FM` in the serial number for the `FlatMaster`).
    #[must_use]
    pub fn matches_usb(self, vid: u16, pid: u16, serial_number: Option<&str>) -> bool {
        let serial = serial_number.unwrap_or_default();
        match self {
            Self::Alnitak => vid == 0x0403 && pid == 0x6001 && serial.starts_with("A8"),
            Self::Artesky => vid == 0x2341 && pid == 0x0043,
            Self::FlatMaster => vid == 0x0403 && pid == 0x6015 && serial.contains("FM"),
        }
    }

    fn panel(self) -> Box<dyn Panel> {
        match self {
            Self::Alnitak => Box::<alnitak::Alnitak>::default(),
            Self::Artesky => Box::<artesky::Artesky>::default(),
            Self::FlatMaster => Box::<flatmaster::FlatMaster>::default(),
        }
    }
}

/// What a panel reports when it connects.
pub(crate) struct PanelInfo {
    pub(crate) caps: FlatDeviceCaps,
    pub(crate) description: String,
}

/// One protocol family. All calls block on serial I/O and run on the device thread.
pub(crate) trait Panel: Send {
    /// Port settings.
    fn settings(&self) -> PortSettings;
    /// Identify the device after the port was opened.
    fn connect(&mut self, link: &mut dyn SerialLink, port: &str) -> DeviceResult<PanelInfo>;
    /// Prepare for closing the port.
    fn disconnect(&mut self, _link: &mut dyn SerialLink) -> DeviceResult<()> {
        Ok(())
    }
    /// Current state.
    fn status(&mut self, link: &mut dyn SerialLink) -> DeviceResult<FlatDeviceStatus>;
    /// Start opening the cover.
    fn open_cover(&mut self, _link: &mut dyn SerialLink) -> DeviceResult<()> {
        Err(DeviceError::not_supported("cover motion"))
    }
    /// Start closing the cover.
    fn close_cover(&mut self, _link: &mut dyn SerialLink) -> DeviceResult<()> {
        Err(DeviceError::not_supported("cover motion"))
    }
    /// Switch the light.
    fn set_light(&mut self, link: &mut dyn SerialLink, on: bool) -> DeviceResult<()>;
    /// Set the brightness (clamped to the device range).
    fn set_brightness(&mut self, link: &mut dyn SerialLink, brightness: u32) -> DeviceResult<()>;
}

type Opener = Box<dyn FnMut(PortSettings) -> DeviceResult<Box<dyn SerialLink>> + Send>;

struct Session {
    port: String,
    open: Opener,
    panel: Box<dyn Panel>,
    link: Option<Box<dyn SerialLink>>,
}

impl Session {
    fn with_link<R>(
        &mut self,
        f: impl FnOnce(&mut dyn Panel, &mut dyn SerialLink) -> DeviceResult<R>,
    ) -> DeviceResult<R> {
        let link = self
            .link
            .as_deref_mut()
            .ok_or_else(DeviceError::not_connected)?;
        let result = f(self.panel.as_mut(), link);
        if result
            .as_ref()
            .is_err_and(|error| error.kind == ErrorKind::Disconnected)
        {
            self.link = None;
        }
        result
    }
}

/// Flat device driver for a serial panel. Serial I/O runs on a dedicated device thread.
pub struct SerialFlatDevice {
    thread: DeviceThread<Session>,
    caps: Option<FlatDeviceCaps>,
}

impl SerialFlatDevice {
    /// Driver for `model` on serial port `port`.
    pub fn new(model: FlatModel, port: &str) -> DeviceResult<Self> {
        let path = port.to_owned();
        Self::with_opener(
            model,
            port,
            Box::new(move |settings| {
                SerialPortLink::open(&path, settings).map(|link| Box::new(link) as Box<_>)
            }),
        )
    }

    fn with_opener(model: FlatModel, port: &str, open: Opener) -> DeviceResult<Self> {
        let port = port.to_owned();
        let thread = DeviceThread::spawn(&format!("flat-{}", model.key()), move || {
            Ok(Session {
                port,
                open,
                panel: model.panel(),
                link: None,
            })
        })?;
        Ok(Self { thread, caps: None })
    }

    async fn run<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut dyn Panel, &mut dyn SerialLink) -> DeviceResult<R> + Send + 'static,
    ) -> DeviceResult<R> {
        self.thread.call(move |session| session.with_link(f)).await
    }
}

impl FlatDeviceDriver for SerialFlatDevice {
    async fn connect(&mut self) -> DeviceResult<()> {
        let info = self
            .thread
            .call(|session| {
                session.link = None;
                let mut link = (session.open)(session.panel.settings())?;
                let info = session.panel.connect(link.as_mut(), &session.port)?;
                session.link = Some(link);
                Ok(info)
            })
            .await?;
        tracing::info!(description = %info.description, "flat panel connected");
        self.caps = Some(info.caps);
        Ok(())
    }

    async fn disconnect(&mut self) -> DeviceResult<()> {
        self.caps = None;
        self.thread
            .call(|session| {
                if let Some(mut link) = session.link.take()
                    && let Err(error) = session.panel.disconnect(link.as_mut())
                {
                    tracing::debug!(%error, "flat panel disconnect command failed");
                }
                Ok(())
            })
            .await
    }

    fn capabilities(&mut self) -> impl Future<Output = DeviceResult<FlatDeviceCaps>> + Send {
        std::future::ready(self.caps.clone().ok_or_else(DeviceError::not_connected))
    }

    async fn status(&mut self) -> DeviceResult<FlatDeviceStatus> {
        self.run(|panel, link| panel.status(link)).await
    }

    async fn open_cover(&mut self) -> DeviceResult<()> {
        self.run(|panel, link| panel.open_cover(link)).await
    }

    async fn close_cover(&mut self) -> DeviceResult<()> {
        self.run(|panel, link| panel.close_cover(link)).await
    }

    async fn set_light(&mut self, on: bool) -> DeviceResult<()> {
        self.run(move |panel, link| panel.set_light(link, on)).await
    }

    async fn set_brightness(&mut self, brightness: u32) -> DeviceResult<()> {
        self.run(move |panel, link| panel.set_brightness(link, brightness))
            .await
    }
}

#[cfg(test)]
mod tests {
    use ferrosky_core::kind::DeviceKind;
    use ferrosky_equipment::{
        ActorCtx, CalibratorState, CoverState, DeviceDescriptor, spawn_flat_device,
    };

    use super::*;
    use crate::link::fake::{Reply, ScriptLink};

    fn driver(model: FlatModel, link: &ScriptLink) -> SerialFlatDevice {
        let link = link.clone();
        SerialFlatDevice::with_opener(
            model,
            "COM9",
            Box::new(move |_| Ok(Box::new(link.clone()) as Box<dyn SerialLink>)),
        )
        .unwrap()
    }

    #[test]
    fn usb_matching() {
        assert!(FlatModel::Alnitak.matches_usb(0x0403, 0x6001, Some("A8001234")));
        assert!(!FlatModel::Alnitak.matches_usb(0x0403, 0x6001, Some("FT1234")));
        assert!(FlatModel::Artesky.matches_usb(0x2341, 0x0043, None));
        assert!(FlatModel::FlatMaster.matches_usb(0x0403, 0x6015, Some("PEGASUSFM01")));
        assert!(!FlatModel::FlatMaster.matches_usb(0x0403, 0x6015, Some("DO01")));
        for model in FlatModel::ALL {
            assert_eq!(FlatModel::from_key(model.key()), Some(model));
        }
    }

    #[tokio::test]
    async fn actor_opens_the_cover_through_the_device_thread() {
        let link = ScriptLink::default();
        link.reply(">SOOO\r", "*S99001")
            .reply(">VOOO\r", "*V99001")
            // connect: initial status
            .reply(">SOOO\r", "*S99001")
            .reply(">JOOO\r", "*J99000")
            .reply(">OOOO\r", "*O99OOO")
            .reply(">SOOO\r", "*S99100")
            .reply(">JOOO\r", "*J99000")
            .reply(">SOOO\r", "*S99002")
            .reply(">JOOO\r", "*J99000");
        let descriptor = DeviceDescriptor::new(
            "serial:alnitak:COM9",
            "Alnitak",
            "serial",
            DeviceKind::FlatDevice,
        );
        let mut ctx = ActorCtx::new(DeviceKind::FlatDevice, descriptor);
        ctx.poll_interval = std::time::Duration::from_secs(3600);
        let handle = spawn_flat_device(driver(FlatModel::Alnitak, &link), ctx);
        let ct = ferrosky_core::CancellationToken::new();
        handle.connect(&ct).await.unwrap();
        assert_eq!(
            handle.state().status.unwrap().cover,
            Some(CoverState::Closed)
        );
        handle.open_cover(&ct).await.unwrap();
        assert_eq!(handle.state().status.unwrap().cover, Some(CoverState::Open));
        assert_eq!(
            handle.state().status.unwrap().calibrator,
            Some(CalibratorState::Off)
        );
    }

    #[tokio::test]
    async fn unplugged_port_drops_the_link() {
        let link = ScriptLink::default();
        link.reply("#\n", "OK_FM")
            .reply("V\n", "V:1.0")
            .reply("L:220\n", "L:220")
            .reply("E:0\n", "E:0")
            .expect("E:1\n", &[Reply::Gone]);
        let mut device = driver(FlatModel::FlatMaster, &link);
        device.connect().await.unwrap();
        let error = device.set_light(true).await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Disconnected);
        let error = device.status().await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::NotConnected);
    }
}
