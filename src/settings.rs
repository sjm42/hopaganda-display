// SPDX-License-Identifier: MIT
//! Display settings in two layers. Each field is either **local**, set on this display's own page, or **inherited**:
//! from the relay's record when the display holds one, else the firmware default. The relay's record and the
//! limits come from `hopaganda_proto::settings`, which the relay checks with too.
//!
//! A local value equal to the one it would inherit is not kept: it stays inherited, so a field touched during
//! deployment still follows the relay later.
use crate::{Error, Result};
use hopaganda_proto::settings::{DisplaySettings, Field, TokenHash, valid_token};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub use hopaganda_proto::settings::{PowerMode, Profile};

/// The admin token as stored: a salted PBKDF2 hash, or the plain text of a record from before hashing, kept until a
/// new token is set so that older firmware can still read the record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Token {
    Plain(String),
    Hash(TokenHash),
}

impl Token {
    /// Whether `input` is this token. A hash takes about 0.1 s; the API remembers answers.
    pub fn verify(&self, input: &str) -> bool {
        match self {
            Token::Plain(expected) => {
                !expected.is_empty()
                    && input.len() == expected.len()
                    && input
                        .bytes()
                        .zip(expected.bytes())
                        .fold(0, |diff, (a, b)| diff | (a ^ b))
                        == 0
            }
            Token::Hash(hash) => hash.verify(input),
        }
    }

    fn valid(&self) -> bool {
        match self {
            Token::Plain(text) => valid_token(text),
            Token::Hash(hash) => hash.valid(),
        }
    }
}

/// The local layer as stored under `settings`. Each field is left out unless set locally, so firmware from before
/// relay settings reads the inherited fields as its defaults.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Local {
    #[serde(skip_serializing_if = "Option::is_none")]
    profiles: Option<Vec<Profile>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hostname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    admin_token: Option<Token>,
    #[serde(skip_serializing_if = "Option::is_none")]
    power_mode: Option<PowerMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkin_battery_s: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkin_usb_s: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checkin_jitter_s: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    min_redraw_s: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_hour: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status_line: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    maintenance_idle_s: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stay_awake: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sounds: Option<bool>,
    /// The refresh interval before `refresh_hour`, read from older records and then dropped.
    #[serde(rename = "maintenance_refresh_s", skip_serializing)]
    legacy_refresh_s: Option<u32>,
}

impl Local {
    /// Every field but the admin token, as a partial record.
    fn values(&self) -> DisplaySettings {
        DisplaySettings {
            profiles: self.profiles.clone(),
            hostname: self.hostname.clone(),
            admin_token: None,
            power_mode: self.power_mode,
            checkin_battery_s: self.checkin_battery_s,
            checkin_usb_s: self.checkin_usb_s,
            checkin_jitter_s: self.checkin_jitter_s,
            min_redraw_s: self.min_redraw_s,
            refresh_hour: self.refresh_hour,
            status_line: self.status_line,
            maintenance_idle_s: self.maintenance_idle_s,
            stay_awake: self.stay_awake,
            sounds: self.sounds,
        }
    }

    /// Take every field but the admin token from `values`.
    fn set_values(&mut self, values: DisplaySettings) {
        let token = self.admin_token.take();
        *self = Local {
            profiles: values.profiles,
            hostname: values.hostname,
            admin_token: token,
            power_mode: values.power_mode,
            checkin_battery_s: values.checkin_battery_s,
            checkin_usb_s: values.checkin_usb_s,
            checkin_jitter_s: values.checkin_jitter_s,
            min_redraw_s: values.min_redraw_s,
            refresh_hour: values.refresh_hour,
            status_line: values.status_line,
            maintenance_idle_s: values.maintenance_idle_s,
            stay_awake: values.stay_awake,
            sounds: values.sounds,
            legacy_refresh_s: None,
        };
    }

    /// The fields set here, as a mask of [`Field::bit`].
    pub fn fields(&self) -> u32 {
        self.values().fields()
            | if self.admin_token.is_some() {
                Field::AdminToken.bit()
            } else {
                0
            }
    }

    fn clear(&mut self, field: Field) {
        if field == Field::AdminToken {
            self.admin_token = None;
        } else {
            let mut values = self.values();
            values.clear(field);
            self.set_values(values);
        }
    }

    pub fn validate(&self) -> Result<()> {
        let values_ok = self.values().validate().is_ok();
        if values_ok && self.admin_token.as_ref().is_none_or(Token::valid) {
            Ok(())
        } else {
            Err(Error::Settings)
        }
    }
}

/// The relay's record as this display holds it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelaySettings {
    /// The SHA-256 of the record as it arrived, which `Hello` reports.
    pub fingerprint: [u8; 32],
    pub values: DisplaySettings,
}

/// Where a field's value comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Local,
    Relay,
    Default,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Local => "local",
            Source::Relay => "relay",
            Source::Default => "default",
        }
    }
}

/// The settings in effect: each field from its layer.
#[derive(Clone, PartialEq)]
pub struct Settings {
    pub profiles: Vec<Profile>,
    /// Empty for the default name.
    pub hostname: String,
    pub admin_token: Option<Token>,
    pub power_mode: PowerMode,
    pub checkin_battery_s: u32,
    pub checkin_usb_s: u32,
    pub checkin_jitter_s: u32,
    pub min_redraw_s: u32,
    /// The local hour, 0–23, of the daily panel refresh.
    pub refresh_hour: u8,
    /// Draw the status line (battery, ID, revision, update time) over content.
    pub status_line: bool,
    pub maintenance_idle_s: u32,
    /// Keep maintenance Wi-Fi and HTTP running instead of sleeping.
    pub stay_awake: bool,
    pub sounds: bool,
}

impl Default for Settings {
    fn default() -> Self {
        effective(&Local::default(), None)
    }
}

/// What a field inherits: the relay's value when its record gives one, else the firmware default.
fn inherited(relay: Option<&RelaySettings>) -> DisplaySettings {
    match relay {
        Some(r) => r.values.or(&DisplaySettings::defaults()),
        None => DisplaySettings::defaults(),
    }
}

/// The settings in effect from both layers.
pub fn effective(local: &Local, relay: Option<&RelaySettings>) -> Settings {
    let values = local.values().or(&inherited(relay));
    let defaults = DisplaySettings::defaults();
    let pick = |v: Option<u32>, d: Option<u32>| v.or(d).unwrap_or_default();
    Settings {
        profiles: values.profiles.unwrap_or_default(),
        hostname: values.hostname.unwrap_or_default(),
        admin_token: local
            .admin_token
            .clone()
            .or_else(|| relay.and_then(|r| r.values.admin_token).map(Token::Hash)),
        power_mode: values.power_mode.unwrap_or_default(),
        checkin_battery_s: pick(values.checkin_battery_s, defaults.checkin_battery_s),
        checkin_usb_s: pick(values.checkin_usb_s, defaults.checkin_usb_s),
        checkin_jitter_s: pick(values.checkin_jitter_s, defaults.checkin_jitter_s),
        min_redraw_s: pick(values.min_redraw_s, defaults.min_redraw_s),
        refresh_hour: values.refresh_hour.or(defaults.refresh_hour).unwrap_or_default(),
        status_line: values.status_line.or(defaults.status_line).unwrap_or(true),
        maintenance_idle_s: pick(values.maintenance_idle_s, defaults.maintenance_idle_s),
        stay_awake: values.stay_awake.unwrap_or(false),
        sounds: values.sounds.or(defaults.sounds).unwrap_or(true),
    }
}

/// Where each field's value comes from.
pub fn source(local: &Local, relay: Option<&RelaySettings>, field: Field) -> Source {
    if local.fields() & field.bit() != 0 {
        Source::Local
    } else if relay.is_some_and(|r| r.values.has(field)) {
        Source::Relay
    } else {
        Source::Default
    }
}

/// Drop local values equal to what they would inherit. A plain-text token is checked against the relay's hash.
pub fn collapse(local: &mut Local, relay: Option<&RelaySettings>) {
    let inherited = inherited(relay);
    let mut values = local.values();
    for field in Field::ALL {
        if field != Field::AdminToken && values.has(field) && values.same(&inherited, field) {
            values.clear(field);
        }
    }
    // An empty hostname is the default name.
    if values.hostname.as_deref() == Some("") && inherited.hostname.is_none() {
        values.hostname = None;
    }
    local.set_values(values);
    let relay_token = relay.and_then(|r| r.values.admin_token);
    match (&local.admin_token, relay_token) {
        (Some(Token::Plain(text)), _) if text.is_empty() => local.admin_token = None,
        (Some(Token::Plain(text)), Some(hash)) if hash.verify(text) => local.admin_token = None,
        (Some(Token::Hash(mine)), Some(theirs)) if *mine == theirs => local.admin_token = None,
        _ => {}
    }
    local.legacy_refresh_s = None;
}

/// The settings for the page: values in effect with secrets left out, where each comes from, and whether a relay
/// record is held and managed.
pub fn page(local: &Local, relay: Option<&RelaySettings>, managed: bool) -> Value {
    let s = effective(local, relay);
    let sources: Map<String, Value> = Field::ALL
        .into_iter()
        .map(|f| (f.name().to_string(), source(local, relay, f).name().into()))
        .collect();
    serde_json::json!({
        "profiles": s.profiles.iter().map(|p| serde_json::json!({"ssid": p.ssid})).collect::<Vec<_>>(),
        "hostname": s.hostname,
        "admin_token": s.admin_token.is_some(),
        "power_mode": s.power_mode,
        "checkin_battery_s": s.checkin_battery_s,
        "checkin_usb_s": s.checkin_usb_s,
        "checkin_jitter_s": s.checkin_jitter_s,
        "min_redraw_s": s.min_redraw_s,
        "refresh_hour": s.refresh_hour,
        "status_line": s.status_line,
        "maintenance_idle_s": s.maintenance_idle_s,
        "stay_awake": s.stay_awake,
        "sounds": s.sounds,
        "sources": sources,
        "relay_settings": relay.is_some(),
        "managed": managed,
    })
}

/// Apply a change from the page. A field set to `null` inherits again; any other value becomes local, unless it
/// equals what the field would inherit. `admin_token` is a new token as text, or empty or `null` to inherit. Wi-Fi
/// profiles without a password keep the one in effect for the same network. Returns the new local layer.
pub fn patch(
    local: &Local,
    relay: Option<&RelaySettings>,
    bytes: &[u8],
    salt: impl FnOnce() -> [u8; 16],
) -> Result<Local> {
    let update: Value = serde_json::from_slice(bytes)?;
    let Value::Object(changes) = update else {
        return Err(Error::Settings);
    };
    let current = effective(local, relay);
    let mut salt = Some(salt);
    let mut next = local.clone();
    let mut values = serde_json::to_value(local.values())?;
    let target = values.as_object_mut().ok_or(Error::Settings)?;
    for (key, mut value) in changes {
        let field = Field::from_name(&key).ok_or(Error::Malformed)?;
        match field {
            Field::AdminToken => match value {
                Value::Null => next.admin_token = None,
                Value::String(text) if text.is_empty() => next.admin_token = None,
                Value::String(text) if valid_token(&text) => {
                    let inherited = relay.and_then(|r| r.values.admin_token);
                    next.admin_token = if inherited.is_some_and(|h| h.verify(&text)) {
                        None
                    } else {
                        let salt = salt.take().ok_or(Error::Settings)?;
                        Some(Token::Hash(TokenHash::new(&text, salt())))
                    };
                }
                _ => return Err(Error::Settings),
            },
            _ if value.is_null() => {
                target.remove(&key);
            }
            Field::Profiles => {
                for profile in value.as_array_mut().ok_or(Error::Settings)? {
                    let old = current.profiles.iter().find(|p| profile["ssid"] == p.ssid);
                    if let (Some(old), Some(obj)) = (old, profile.as_object_mut())
                        && !obj.contains_key("password")
                    {
                        obj.insert("password".into(), old.password.clone().into());
                    }
                }
                target.insert(key, value);
            }
            _ => {
                target.insert(key, value);
            }
        }
    }
    let values: DisplaySettings = serde_json::from_value(values).map_err(|_| Error::Settings)?;
    values.validate().map_err(|_| Error::Settings)?;
    next.set_values(values);
    collapse(&mut next, relay);
    next.validate()?;
    Ok(next)
}

/// Inherit these fields again, or every field when `fields` is empty.
pub fn inherit(local: &Local, fields: &[Field]) -> Local {
    if fields.is_empty() {
        return Local::default();
    }
    let mut next = local.clone();
    for &field in fields {
        next.clear(field);
    }
    next
}

impl Settings {
    /// Check-in interval for the configured power profile; Auto follows the charger's report of external power.
    pub fn checkin_s(&self, external: bool) -> u32 {
        match self.power_mode {
            PowerMode::Usb => self.checkin_usb_s,
            PowerMode::Auto if external => self.checkin_usb_s,
            PowerMode::Auto | PowerMode::Battery => self.checkin_battery_s,
        }
    }
}
