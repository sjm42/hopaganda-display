// SPDX-License-Identifier: MIT
//! The display's side of the BLE link contract: the relay binding in the durable record, the `Hello` greeting and how
//! each relay answer changes local state. Radio work lives in the device layer.
use super::*;
use hopaganda_proto::{
    firmware::{BLOCK_BYTES, DISPLAY_PROJECT, Header},
    link::{
        self, Features, FirmwareOffer, FrameOffer, FrameState, Hello, Reject, Request as LinkRequest,
        Response as LinkResponse, SettingsOffer, SettingsState,
    },
    settings::{DisplaySettings, fingerprint},
};

/// Enrollment scans this long for an enrolling relay before giving up.
pub const ENROLL_S: u64 = 300;
/// Failed pairings before the display draws a new code.
pub const MAX_PAIRING_FAILURES: u8 = 3;
/// Model name in `Hello`, within the protocol's 16-byte limit.
pub const LINK_MODEL: &str = "E1002";
/// Clock readings before November 2023 count as unset: the clock only counts time since power-up.
pub const CALENDAR_MS: u64 = 1_700_000_000_000;
/// A set clock this close to the relay's is left alone.
pub const CLOCK_TOLERANCE_MS: i64 = 2000;

/// The relay's time from its `Welcome`, when it should replace a local clock reading `now_ms`: the new time and the
/// step in milliseconds. Only call this for an answer already accepted from the bound relay.
pub fn clock_correction(answer: &[u8], now_ms: u64) -> Option<(u64, i64)> {
    let Ok(LinkResponse::Welcome {
        utc_ms: Some(relay_ms), ..
    }) = link::decode_response(answer)
    else {
        return None;
    };
    let step = i64::try_from(relay_ms).ok()?.checked_sub(i64::try_from(now_ms).ok()?)?;
    (relay_ms >= CALENDAR_MS && (now_ms < CALENDAR_MS || step.abs() >= CLOCK_TOLERANCE_MS)).then_some((relay_ms, step))
}

/// How far the relay's clock in its `Welcome` runs ahead of a set local clock reading `now_ms`, in milliseconds.
pub fn relay_offset(answer: &[u8], now_ms: u64) -> Option<i64> {
    let Ok(LinkResponse::Welcome {
        utc_ms: Some(relay_ms), ..
    }) = link::decode_response(answer)
    else {
        return None;
    };
    (relay_ms >= CALENDAR_MS && now_ms >= CALENDAR_MS).then(|| relay_ms as i64 - now_ms as i64)
}

/// The relay's UTC offset in minutes from its `Welcome`, when it sends one.
pub fn relay_utc_offset(answer: &[u8]) -> Option<i16> {
    match link::decode_response(answer) {
        Ok(LinkResponse::Welcome { utc_offset_min, .. }) => utc_offset_min,
        _ => None,
    }
}

/// The relay's settings for this display from its `Welcome`, when it names them.
pub fn settings_offer(answer: &[u8]) -> Option<SettingsOffer> {
    match link::decode_response(answer) {
        Ok(LinkResponse::Welcome { settings, .. }) => settings,
        _ => None,
    }
}

/// UTC seconds as `2026-12-18 14:05:09 UTC`.
pub fn utc_text(seconds: u64) -> String {
    // Civil date from days since the epoch (Howard Hinnant's algorithm).
    let days = (seconds / 86_400) as i64 + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let rest = seconds % 86_400;
    format!(
        "{year}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// The relay this display belongs to: its device ID and BLE identity address, most significant byte first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub relay: String,
    pub address: [u8; 6],
    pub random: bool,
}

impl Binding {
    pub fn address_text(&self) -> String {
        let [a, b, c, d, e, f] = self.address;
        format!("{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}")
    }
}

/// What a relay answer meant for this display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Enrollment finished. The binding is stored.
    Enrolled,
    /// A normal check-in.
    Known,
    /// The operator removed this display. The binding and the stored frame are gone; the caller deletes the bond.
    Removed,
    /// The relay refused the greeting. State is unchanged.
    Rejected(Reject),
    /// An answer that does not fit this display's state, such as another relay's ID. State is unchanged.
    Unexpected,
}

/// How a wake reports itself in `Hello`. Check-ins from maintenance say so instead.
pub fn start(start: policy::Start) -> link::Start {
    match start {
        policy::Start::PowerOn => link::Start::PowerUp,
        policy::Start::Reset => link::Start::Reset,
        policy::Start::Abnormal => link::Start::Abnormal,
        policy::Start::Timer => link::Start::Timer,
        policy::Start::Button => link::Start::Button,
    }
}

impl<S: Store, F: Slots> Display<S, F> {
    pub fn binding(&self) -> Option<&Binding> {
        self.state.relay.as_ref()
    }

    /// The encoded greeting for this wake, with the relay's signal strength as measured on the open link.
    pub fn hello(&self, start: link::Start, relay_rssi_dbm: Option<i8>) -> Result<Vec<u8>> {
        let stored = self.state.frame.as_ref().map(|f| FrameState {
            revision: f.revision,
            fingerprint: f.fingerprint,
        });
        let applied = self.state.applied.as_ref().map(|a| FrameState {
            revision: a.revision,
            fingerprint: a.fingerprint,
        });
        link::encode_request(&LinkRequest::Hello(Hello {
            display: self.id,
            model: LINK_MODEL,
            firmware: VERSION,
            build: self.build,
            width: panel::WIDTH,
            height: panel::HEIGHT,
            format: panel::FORMAT.id(),
            features: Features(
                Features::BATTERY
                    | Features::BUTTONS
                    | Features::BUZZER
                    | Features::LED
                    | Features::LOCAL_TIME
                    | Features::SETTINGS
                    | Features::MANAGED,
            ),
            start,
            battery_mv: self.battery_mv,
            power: self.power,
            relay_rssi_dbm,
            // A corrupt stored frame is reported as absent so the relay sends a complete one.
            stored: stored.filter(|_| !self.corrupt),
            applied,
            settings: Some(self.settings_state()),
            address: self.address,
        }))
        .map_err(|_| Error::Malformed)
    }

    /// The relay record this display holds and the fields it sets itself, for `Hello`.
    pub fn settings_state(&self) -> SettingsState {
        SettingsState {
            fingerprint: self.state.relay_settings.as_ref().map(|r| r.fingerprint),
            local: self.state.settings.fields(),
        }
    }

    /// Whether the record a `Welcome` names differs from the one held.
    pub fn settings_wanted(&self, offer: &SettingsOffer) -> bool {
        self.state
            .relay_settings
            .as_ref()
            .is_none_or(|r| r.fingerprint != offer.fingerprint)
    }

    /// Take the relay's answer to `Settings`. Local values equal to the new ones become inherited. A record that does
    /// not decode or holds a value out of limits is refused whole, and the one held stays.
    pub fn take_relay_settings(&mut self, answer: &[u8], uptime: u64) -> Result<()> {
        let Ok(LinkResponse::Settings(bytes)) = link::decode_response(answer) else {
            self.event(uptime, "Relay settings answer unexpected");
            return Err(Error::Malformed);
        };
        let values = match DisplaySettings::decode(bytes) {
            Ok(values) => values,
            Err(_) => {
                self.event(uptime, "Relay settings refused");
                return Err(Error::Settings);
            }
        };
        let relay = settings::RelaySettings {
            fingerprint: fingerprint(bytes),
            values,
        };
        let mut next = self.state.clone();
        settings::collapse(&mut next.settings, Some(&relay));
        next.relay_settings = Some(relay);
        self.commit(next)?;
        self.event(uptime, "Relay settings received");
        Ok(())
    }

    /// Apply a relay answer. `peer` is the relay's identity address on this link; `enrolling` says whether the display
    /// paired in an enrollment on this link rather than restoring encryption from its bond. An image on trial
    /// defers settings changes until it is confirmed, keeping the record readable by the rollback image.
    pub fn link_answer(
        &mut self,
        answer: &[u8],
        peer: ([u8; 6], bool),
        enrolling: bool,
        uptime: u64,
        accept_settings: bool,
    ) -> Result<Outcome> {
        let answer = link::decode_response(answer).map_err(|_| Error::Malformed)?;
        let bound = self.state.relay.clone();
        let outcome = match answer {
            LinkResponse::Welcome {
                relay,
                status: link::Status::Enrolled,
                settings,
                ..
            } if enrolling && bound.is_none() => {
                let mut next = self.state.clone();
                next.relay = Some(Binding {
                    relay: relay.to_string(),
                    address: peer.0,
                    random: peer.1,
                });
                if accept_settings {
                    apply_settings_policy(&mut next, settings);
                }
                self.commit(next)?;
                self.event(uptime, "Enrolled with relay");
                Outcome::Enrolled
            }
            LinkResponse::Welcome {
                relay,
                status,
                settings,
                ..
            } if !enrolling => {
                if bound
                    .filter(|b| b.relay == relay.to_string() && (b.address, b.random) == peer)
                    .is_none()
                {
                    self.event(uptime, "Answer from an unexpected relay");
                    return Ok(Outcome::Unexpected);
                }
                match status {
                    link::Status::Known => {
                        if accept_settings {
                            let mut next = self.state.clone();
                            apply_settings_policy(&mut next, settings);
                            let event = if next.settings_managed != self.state.settings_managed {
                                Some(if next.settings_managed {
                                    "Local settings locked by the relay"
                                } else {
                                    "Local settings unlocked"
                                })
                            } else if next.settings != self.state.settings {
                                Some("Local settings dropped at the relay's request")
                            } else {
                                None
                            };
                            self.commit(next)?;
                            if let Some(event) = event {
                                self.event(uptime, event);
                            }
                        }
                        Outcome::Known
                    }
                    link::Status::Removed => {
                        // The content came from that relay: drop it too, so the panel shows the unpaired screen.
                        let mut next = self.state.clone();
                        next.relay = None;
                        next.settings_managed = false;
                        next.frame = None;
                        next.applied = None;
                        self.commit(next)?;
                        self.event(uptime, "Removed by relay");
                        Outcome::Removed
                    }
                    link::Status::Enrolled => {
                        self.event(uptime, "Unexpected enrollment answer");
                        Outcome::Unexpected
                    }
                }
            }
            LinkResponse::Rejected(reason) => {
                self.event(
                    uptime,
                    match reason {
                        Reject::Unknown => "Relay does not know this display",
                        Reject::Busy => "Relay busy",
                        Reject::Unsupported => "Relay link version unsupported",
                        Reject::Malformed => "Relay rejected the greeting",
                        Reject::Stale => "Relay offer changed",
                    },
                );
                Outcome::Rejected(reason)
            }
            _ => {
                self.event(uptime, "Unexpected relay answer");
                Outcome::Unexpected
            }
        };
        Ok(outcome)
    }

    /// Forget the relay after a physical reset decision, without an answer from it.
    pub fn unbind(&mut self, uptime: u64) -> Result<()> {
        if self.state.relay.is_none() {
            return Ok(());
        }
        let mut next = self.state.clone();
        next.relay = None;
        next.settings_managed = false;
        self.commit(next)?;
        self.event(uptime, "Relay binding cleared");
        Ok(())
    }
}

fn apply_settings_policy(state: &mut Snapshot, offer: Option<SettingsOffer>) {
    state.settings_managed = offer.is_some_and(|offer| offer.managed);
    if state.settings_managed || offer.is_some_and(|offer| offer.reset_local) {
        state.settings = settings::Local::default();
    }
}

/// What to do with a relay's offer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfferPlan {
    /// The stored frame has these pixels: adopt the revision, no transfer.
    Adopt,
    /// Fetch the stream.
    Fetch,
    /// The frame does not fit this panel or the stream limit.
    Refuse,
}

impl<S: Store, F: Slots> Display<S, F> {
    pub fn plan_offer(&self, offer: &FrameOffer) -> OfferPlan {
        if (offer.format, offer.width, offer.height) != (panel::FORMAT.id(), panel::WIDTH, panel::HEIGHT)
            || offer.bytes as usize > MAX_STREAM
        {
            return OfferPlan::Refuse;
        }
        match &self.state.frame {
            Some(stored) if stored.fingerprint == offer.fingerprint && !self.corrupt => OfferPlan::Adopt,
            _ => OfferPlan::Fetch,
        }
    }

    /// Take the offered revision for identical stored pixels, without touching the slots.
    pub fn adopt(&mut self, offer: &FrameOffer) -> Result<FrameState> {
        if self.plan_offer(offer) != OfferPlan::Adopt {
            return Err(Error::Frame);
        }
        let mut next = self.state.clone();
        if let Some(f) = next.frame.as_mut() {
            f.revision = offer.revision;
        }
        self.commit(next)?;
        Ok(FrameState {
            revision: offer.revision,
            fingerprint: offer.fingerprint,
        })
    }

    /// Verify and store a complete delivered stream, as for an upload.
    pub fn deliver(&mut self, transfer: Transfer, uptime: u64) -> Result<(Frame, FrameState)> {
        let offer = transfer.offer;
        let stream = transfer.finish()?;
        let upload = Upload {
            format: offer.format,
            width: offer.width,
            height: offer.height,
            fingerprint: Some(offer.fingerprint),
            revision: offer.revision,
        };
        let (frame, _) = self.accept(&stream, upload, uptime)?;
        Ok((
            frame,
            FrameState {
                revision: offer.revision,
                fingerprint: offer.fingerprint,
            },
        ))
    }
}

/// Reassembles an offered stream from in-order chunks. Anything out of order or past the offer is refused.
pub struct Transfer {
    offer: FrameOffer,
    data: Vec<u8>,
}

impl Transfer {
    pub fn new(offer: FrameOffer) -> Result<Self> {
        let mut data = Vec::new();
        data.try_reserve_exact(offer.bytes as usize)
            .map_err(|_| Error::TooLarge)?;
        Ok(Self { offer, data })
    }

    pub fn offer(&self) -> &FrameOffer {
        &self.offer
    }

    /// The next offset to fetch, or `None` when complete.
    pub fn next(&self) -> Option<u32> {
        (self.data.len() < self.offer.bytes as usize).then_some(self.data.len() as u32)
    }

    pub fn push(&mut self, offset: u32, data: &[u8]) -> Result<()> {
        if offset as usize != self.data.len() || self.data.len() + data.len() > self.offer.bytes as usize {
            return Err(Error::Malformed);
        }
        self.data.extend_from_slice(data);
        Ok(())
    }

    fn finish(self) -> Result<Vec<u8>> {
        match self.next() {
            None => Ok(self.data),
            Some(_) => Err(Error::Malformed),
        }
    }
}

/// A six-digit code from 32 random bits, without modulo bias. `None` asks for another sample.
pub fn passkey(random: u32) -> Option<u32> {
    const LIMIT: u32 = u32::MAX - u32::MAX % 1_000_000;
    (random < LIMIT).then_some(random % 1_000_000)
}

/// The code as shown on the display: two groups of three digits.
pub fn passkey_text(code: u32) -> String {
    let text = format!("{code:06}");
    format!("{} {}", &text[..3], &text[3..])
}

/// Whether to take firmware a relay offers.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FirmwareChoice {
    /// A newer version.
    Take,
    /// A forced offer of another build, for development.
    Forced,
    /// This display already runs that build.
    Running,
    /// The same or an older version, or one that is not a plain `major.minor.patch`.
    NotNewer,
    /// This package was installed before and did not survive its trial.
    Refused,
}

/// Whether to take an offered package. `running` and `build` describe this image. A forced offer is taken when the
/// builds differ, whatever the versions; a package of the running build is never taken.
pub fn firmware_choice(
    running: &str,
    build: Option<[u8; 32]>,
    offer: &FirmwareOffer<'_>,
    refused: bool,
) -> FirmwareChoice {
    let newer = ota_allowed(running, offer.version) && !ota_allowed(offer.version, running);
    let forced = offer.force && build.is_some() && offer.build.is_some();
    if build.is_some() && offer.build == build {
        FirmwareChoice::Running
    } else if !newer && !forced {
        FirmwareChoice::NotNewer
    } else if refused {
        FirmwareChoice::Refused
    } else if newer {
        FirmwareChoice::Take
    } else {
        FirmwareChoice::Forced
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum FirmwareError {
    /// A chunk out of order, empty or past the offered length.
    Order,
    Header(hopaganda_proto::Error),
    /// The package is for another project, model or version than offered.
    Mismatch(&'static str),
    /// Block `n` did not inflate to its size.
    Block(usize),
    /// The package or the image does not match its SHA-256.
    Digest(&'static str),
    Incomplete,
}

impl std::fmt::Display for FirmwareError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Order => f.write_str("chunk out of order"),
            Self::Header(e) => write!(f, "package header refused ({e})"),
            Self::Mismatch(what) => write!(f, "package {what} does not match"),
            Self::Block(n) => write!(f, "block {n} is damaged"),
            Self::Digest(what) => write!(f, "{what} SHA-256 does not match"),
            Self::Incomplete => f.write_str("package incomplete"),
        }
    }
}

struct Package {
    image_bytes: u32,
    image_sha256: [u8; 32],
    lengths: Vec<u32>,
}

/// Receives an offered firmware package chunk by chunk and hands back whole image blocks, inflated and in order, for
/// the caller to write to its update slot. Holds at most one compressed block.
pub struct FirmwareTransfer {
    digest: [u8; 32],
    version: String,
    total: u32,
    offset: u32,
    pending: Vec<u8>,
    package: Option<Package>,
    block: usize,
    package_hash: Sha256,
    image_hash: Sha256,
}

impl FirmwareTransfer {
    pub fn new(offer: &FirmwareOffer<'_>) -> Self {
        Self {
            digest: offer.digest,
            version: offer.version.into(),
            total: offer.bytes,
            offset: 0,
            pending: Vec::new(),
            package: None,
            block: 0,
            package_hash: Sha256::new(),
            image_hash: Sha256::new(),
        }
    }

    /// The package offset to fetch next, until the whole package has arrived.
    pub fn next_offset(&self) -> Option<u32> {
        (self.offset < self.total).then_some(self.offset)
    }

    pub fn received(&self) -> u32 {
        self.offset
    }

    /// Image bytes the package unpacks to, once its header has arrived.
    pub fn image_bytes(&self) -> Option<u32> {
        self.package.as_ref().map(|p| p.image_bytes)
    }

    /// Take the chunk at `offset`. Returns the image blocks it completed.
    pub fn push(&mut self, offset: u32, data: &[u8]) -> std::result::Result<Vec<Vec<u8>>, FirmwareError> {
        if offset != self.offset || data.is_empty() || u64::from(offset) + data.len() as u64 > u64::from(self.total) {
            return Err(FirmwareError::Order);
        }
        self.offset += data.len() as u32;
        self.package_hash.update(data);
        self.pending.extend_from_slice(data);
        if self.package.is_none() {
            let header = match Header::parse(&self.pending) {
                Err(hopaganda_proto::Error::Truncated) => return Ok(Vec::new()),
                Err(e) => return Err(FirmwareError::Header(e)),
                Ok(header) => header,
            };
            if header.project != DISPLAY_PROJECT {
                return Err(FirmwareError::Mismatch("project"));
            }
            if header.model != LINK_MODEL {
                return Err(FirmwareError::Mismatch("model"));
            }
            if header.version != self.version {
                return Err(FirmwareError::Mismatch("version"));
            }
            if header.package_bytes() != u64::from(self.total) {
                return Err(FirmwareError::Mismatch("length"));
            }
            let package = Package {
                image_bytes: header.image_bytes,
                image_sha256: header.image_sha256,
                lengths: (0..header.block_count()).map(|i| header.stream_bytes(i)).collect(),
            };
            let skip = header.header_bytes as usize;
            self.pending.drain(..skip);
            self.package = Some(package);
        }
        let Some(package) = &self.package else {
            return Ok(Vec::new());
        };
        let mut blocks = Vec::new();
        while let Some(&length) = package.lengths.get(self.block) {
            let length = length as usize;
            if self.pending.len() < length {
                break;
            }
            let start = u64::from(BLOCK_BYTES) * self.block as u64;
            let expected = (u64::from(package.image_bytes) - start).min(u64::from(BLOCK_BYTES)) as usize;
            let block = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(&self.pending[..length], expected)
                .map_err(|_| FirmwareError::Block(self.block))?;
            if block.len() != expected {
                return Err(FirmwareError::Block(self.block));
            }
            self.pending.drain(..length);
            self.image_hash.update(&block);
            blocks.push(block);
            self.block += 1;
        }
        Ok(blocks)
    }

    /// Check that everything arrived and both digests match. Returns the image length.
    pub fn finish(self) -> std::result::Result<u32, FirmwareError> {
        let package = self.package.ok_or(FirmwareError::Incomplete)?;
        if self.offset != self.total || self.block != package.lengths.len() || !self.pending.is_empty() {
            return Err(FirmwareError::Incomplete);
        }
        if <[u8; 32]>::from(self.package_hash.finalize()) != self.digest {
            return Err(FirmwareError::Digest("package"));
        }
        if <[u8; 32]>::from(self.image_hash.finalize()) != package.image_sha256 {
            return Err(FirmwareError::Digest("image"));
        }
        Ok(package.image_bytes)
    }
}
