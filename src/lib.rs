// SPDX-License-Identifier: MIT
//! E1002 display firmware. The portable core owns settings, the durable record, frame slots, the maintenance API and
//! wake decisions. The device layer owns the panel, buttons, sleep, NVS, the frame partition and maintenance Wi-Fi.
// First, so the crate's println! and eprintln! stamp every console line.
#[macro_use]
pub mod console;
mod api;
#[cfg(target_os = "espidf")]
mod device;
pub mod link;
pub mod panel;
pub mod policy;
pub mod power;
pub mod screens;
mod settings;
pub mod status;

pub use api::{Action, Request, Response, ota_allowed};
#[cfg(target_os = "espidf")]
pub use device::run;
pub use settings::{PowerMode, Settings, Source};

use hopaganda_proto::DeviceId;
use hopaganda_render::Frame;
use policy::Reason;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::VecDeque;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const MODEL: &str = "reTerminal E1002";
pub const MAX_ARCHIVE: usize = 16 * 1024;
/// Largest accepted zlib stream. Six-colour 800 × 480 stored without compression is about 192 KB.
pub const MAX_STREAM: usize = 256 * 1024;
/// Each of the two frame slots in the `frames` partition.
pub const SLOT_BYTES: usize = 512 * 1024;
const SCHEMA: u16 = 1;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Error {
    Malformed,
    TooLarge,
    Settings,
    SettingsManaged,
    Storage,
    Integrity,
    Version,
    Unauthorized,
    Forbidden,
    NotFound,
    Busy,
    Unsupported,
    /// The frame stream or its fingerprint failed verification.
    Frame,
}
pub type Result<T> = std::result::Result<T, Error>;

impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Error::Malformed
    }
}

/// The durable record. A failed replacement must leave the previous committed bytes readable.
pub trait Store {
    fn replace(&mut self, data: &[u8]) -> Result<()>;
    /// Sixteen random bytes, for a token hash salt.
    fn salt(&mut self) -> [u8; 16];
}

/// Two raw frame slots. Writing a slot never touches the other one.
pub trait Slots {
    fn write(&mut self, slot: u8, data: &[u8]) -> Result<()>;
    fn read(&self, slot: u8, len: usize) -> Result<Vec<u8>>;
}

/// The verified compressed frame in a slot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stored {
    pub slot: u8,
    pub bytes: u32,
    pub fingerprint: [u8; 32],
    pub revision: u64,
}

/// What the panel last finished showing from the stored frame.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Applied {
    pub fingerprint: [u8; 32],
    pub revision: u64,
    pub reason: String,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    schema: u16,
    model: String,
    device: String,
    firmware: String,
    /// The local settings layer: only fields set on this display.
    settings: settings::Local,
    frame: Option<Stored>,
    applied: Option<Applied>,
    /// Absent until the display enrolls, so unbound records stay readable by earlier 0.1 firmware.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relay: Option<link::Binding>,
    /// The relay's settings record, once one arrived. Kept when the relay removes the display, so it stays
    /// reachable on the same Wi-Fi with the same admin token; another relay's record replaces it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relay_settings: Option<settings::RelaySettings>,
    /// The last accepted greeting locked local settings. Unmanaged records retain the old format.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    settings_managed: bool,
}

#[derive(Serialize)]
struct Archive {
    state: Snapshot,
    sha256: [u8; 32],
}

/// An archive as read: the digest covers the state exactly as it was written. Decoding and re-encoding would add
/// fields newer firmware knows with their defaults, and an older record would no longer match its digest.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredArchive<'a> {
    #[serde(borrow)]
    state: &'a serde_json::value::RawValue,
    sha256: [u8; 32],
}

/// Frame parameters sent beside the stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Upload {
    pub format: u8,
    pub width: u16,
    pub height: u16,
    pub fingerprint: Option<[u8; 32]>,
    pub revision: u64,
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

pub struct Display<S, F> {
    store: S,
    slots: F,
    id: DeviceId,
    state: Snapshot,
    events: VecDeque<(u64, &'static str)>,
    /// The stored frame failed verification since boot. Request a complete frame irrespective of revision.
    pub corrupt: bool,
    /// The running image's ELF SHA-256, as its application descriptor carries it. Set by the device after opening.
    pub build: Option<[u8; 32]>,
    /// The battery voltage read at this wake, in millivolts. Set by the device after opening.
    pub battery_mv: Option<u16>,
    /// The power source and charging state read from the charger at this wake. Set by the device after opening.
    pub power: Option<hopaganda_proto::link::Power>,
    /// The IPv4 address of the maintenance page on station Wi-Fi, reported in `Hello` so the relay can link to it.
    /// Never the setup network's. Set by the device while maintenance serves it.
    pub address: Option<[u8; 4]>,
    /// Tokens already checked, by SHA-256, and whether each grants admin. Hashes take a tenth of a second to check.
    /// Cleared when settings change.
    tokens: Vec<([u8; 32], bool)>,
}

/// The first four bytes of a build in hex: what consoles and pages show, as the ESP-IDF boot log prints it.
pub fn short_build(build: &[u8; 32]) -> String {
    hex(&build[..4])
}

impl<S: Store, F: Slots> Display<S, F> {
    pub fn open(id: DeviceId, store: S, slots: F, record: Option<&[u8]>) -> Result<Self> {
        let state = Snapshot {
            schema: SCHEMA,
            model: MODEL.into(),
            device: id.to_string(),
            firmware: VERSION.into(),
            settings: settings::Local::default(),
            frame: None,
            applied: None,
            relay: None,
            relay_settings: None,
            settings_managed: false,
        };
        let mut display = Self {
            store,
            slots,
            id,
            state,
            events: VecDeque::new(),
            corrupt: false,
            build: None,
            battery_mv: None,
            power: None,
            address: None,
            tokens: Vec::new(),
        };
        if let Some(bytes) = record {
            display.state = display.verify(bytes)?;
            // A record from before relay settings holds every field: keep only those that differ from what they
            // inherit. Written with the next change.
            settings::collapse(&mut display.state.settings, display.state.relay_settings.as_ref());
        }
        display.event(0, "Boot");
        Ok(display)
    }

    pub fn id(&self) -> DeviceId {
        self.id
    }

    /// The relay's name for this display: the hostname in its settings record, whatever hostname is in effect.
    pub fn relay_name(&self) -> Option<&str> {
        let relay = self.state.relay_settings.as_ref()?;
        relay.values.hostname.as_deref().filter(|name| !name.is_empty())
    }

    /// The settings in effect.
    pub fn settings(&self) -> Settings {
        settings::effective(&self.state.settings, self.state.relay_settings.as_ref())
    }

    /// Where a setting's value comes from.
    pub fn settings_source(&self, field: hopaganda_proto::settings::Field) -> Source {
        settings::source(&self.state.settings, self.state.relay_settings.as_ref(), field)
    }

    pub fn stored(&self) -> Option<&Stored> {
        self.state.frame.as_ref()
    }

    pub fn applied_state(&self) -> Option<&Applied> {
        self.state.applied.as_ref()
    }

    pub fn event(&mut self, uptime: u64, detail: &'static str) {
        if self.events.len() == 64 {
            self.events.pop_front();
        }
        self.events.push_back((uptime, detail));
    }

    fn record(&self, state: &Snapshot) -> Result<Vec<u8>> {
        let sha256 = digest(&serde_json::to_vec(state)?);
        let bytes = serde_json::to_vec(&Archive {
            state: state.clone(),
            sha256,
        })?;
        if bytes.len() > MAX_ARCHIVE {
            return Err(Error::TooLarge);
        }
        Ok(bytes)
    }

    fn verify(&self, data: &[u8]) -> Result<Snapshot> {
        if data.len() > MAX_ARCHIVE {
            return Err(Error::TooLarge);
        }
        let stored: StoredArchive<'_> = serde_json::from_slice(data)?;
        if digest(stored.state.get().as_bytes()) != stored.sha256 {
            return Err(Error::Integrity);
        }
        let state: Snapshot = serde_json::from_str(stored.state.get())?;
        if state.schema != SCHEMA
            || state.model != MODEL
            || state.device != self.id.to_string()
            || !ota_allowed(&state.firmware, &state.firmware)
        {
            return Err(Error::Version);
        }
        state.settings.validate()?;
        if state.settings_managed && (state.relay.is_none() || state.settings != settings::Local::default()) {
            return Err(Error::Settings);
        }
        if state
            .relay_settings
            .as_ref()
            .is_some_and(|r| r.values.validate().is_err())
        {
            return Err(Error::Settings);
        }
        if state
            .frame
            .as_ref()
            .is_some_and(|f| f.slot > 1 || f.bytes == 0 || f.bytes as usize > MAX_STREAM || f.revision == 0)
        {
            return Err(Error::Integrity);
        }
        Ok(state)
    }

    fn commit(&mut self, mut next: Snapshot) -> Result<()> {
        if next == self.state {
            return Ok(());
        }
        next.firmware = VERSION.into();
        let data = self.record(&next)?;
        self.store.replace(&data)?;
        if (&next.settings, &next.relay_settings) != (&self.state.settings, &self.state.relay_settings) {
            self.tokens.clear();
        }
        self.state = next;
        Ok(())
    }

    /// Read and verify the stored frame. A failure marks the frame corrupt; the caller shows a local screen.
    pub fn content(&mut self, uptime: u64) -> Result<Option<Frame>> {
        let Some(stored) = self.state.frame.clone() else {
            return Ok(None);
        };
        let verified = self.slots.read(stored.slot, stored.bytes as usize).and_then(|stream| {
            Frame::decompress(
                panel::FORMAT,
                panel::WIDTH,
                panel::HEIGHT,
                &stream,
                Some(&stored.fingerprint),
            )
            .map_err(|_| Error::Frame)
        });
        match verified {
            Ok(frame) => {
                self.corrupt = false;
                Ok(Some(frame))
            }
            Err(error) => {
                if !self.corrupt {
                    self.event(uptime, "Stored image invalid");
                }
                self.corrupt = true;
                Err(error)
            }
        }
    }

    /// Verify a complete stream, then store it durably in the inactive slot. Returns the frame and whether the
    /// stored pixels changed. An interrupted or invalid upload leaves the previous frame and record intact.
    pub fn accept(&mut self, stream: &[u8], upload: Upload, uptime: u64) -> Result<(Frame, bool)> {
        if stream.len() > MAX_STREAM {
            return Err(Error::TooLarge);
        }
        if (upload.format, upload.width, upload.height) != (panel::FORMAT.id(), panel::WIDTH, panel::HEIGHT) {
            return Err(Error::Unsupported);
        }
        let frame = Frame::decompress(
            panel::FORMAT,
            panel::WIDTH,
            panel::HEIGHT,
            stream,
            upload.fingerprint.as_ref(),
        )
        .map_err(|_| Error::Frame)?;
        let fingerprint = frame.fingerprint();
        let current = self.state.frame.clone();
        // Equal pixels at a new revision update the revision without rewriting the slot.
        if let Some(stored) = &current
            && stored.fingerprint == fingerprint
            && !self.corrupt
        {
            let mut next = self.state.clone();
            if let Some(f) = next.frame.as_mut() {
                f.revision = upload.revision.max(stored.revision);
            }
            self.commit(next)?;
            return Ok((frame, false));
        }
        let slot = current.as_ref().map_or(0, |s| 1 - s.slot);
        self.slots.write(slot, stream)?;
        if self.slots.read(slot, stream.len())? != stream {
            self.event(uptime, "Frame write verify failed");
            return Err(Error::Storage);
        }
        let revision = if upload.revision == 0 {
            current.as_ref().map_or(1, |s| s.revision.saturating_add(1))
        } else {
            upload.revision
        };
        let mut next = self.state.clone();
        next.frame = Some(Stored {
            slot,
            bytes: stream.len() as u32,
            fingerprint,
            revision,
        });
        self.commit(next)?;
        self.corrupt = false;
        self.event(uptime, "Frame stored");
        Ok((frame, true))
    }

    /// Record a completed physical refresh of the stored frame. Writes flash only when the state changes.
    pub fn applied(&mut self, fingerprint: [u8; 32], reason: Reason) -> Result<()> {
        let Some(stored) = &self.state.frame else { return Ok(()) };
        if stored.fingerprint != fingerprint {
            return Ok(());
        }
        let applied = Applied {
            fingerprint,
            revision: stored.revision,
            reason: serde_json::to_value(reason)?.as_str().unwrap_or("unknown").to_owned(),
        };
        if self
            .state
            .applied
            .as_ref()
            .is_some_and(|a| a.fingerprint == applied.fingerprint && a.revision == applied.revision)
        {
            return Ok(());
        }
        let mut next = self.state.clone();
        next.applied = Some(applied);
        self.commit(next)
    }

    /// Diagnostic text for the local screen. No secrets.
    pub fn diagnostics(&self, extra: &[String]) -> Vec<String> {
        let build = self.build.map(|b| format!(" {}", short_build(&b))).unwrap_or_default();
        let mut lines = vec![format!("ID {}", self.id), format!("Firmware {VERSION}{build}")];
        lines.extend(extra.iter().cloned());
        match (&self.state.frame, self.corrupt) {
            (_, true) => lines.push("Image: invalid, needs resend".into()),
            (Some(f), false) => lines.push(format!("Image r{} {}", f.revision, &hex(&f.fingerprint)[..12])),
            (None, false) => lines.push("Image: none".into()),
        }
        if let Some(a) = &self.state.applied {
            lines.push(format!("Shown r{} ({})", a.revision, a.reason));
        }
        lines.push(match &self.state.relay {
            Some(b) => format!("Relay {}", b.relay),
            None => "Relay: not paired".into(),
        });
        lines
    }
}

#[cfg(test)]
mod tests;
