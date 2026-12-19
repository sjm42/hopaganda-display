// SPDX-License-Identifier: MIT
use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A maintenance Wi-Fi network. Ordinary operation never uses Wi-Fi.
#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    pub ssid: String,
    pub(crate) password: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerMode {
    /// The USB interval while the charger reports external power, else the battery interval.
    #[default]
    Auto,
    Battery,
    Usb,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub profiles: Vec<Profile>,
    pub hostname: String,
    pub admin_token: String,
    pub power_mode: PowerMode,
    pub checkin_battery_s: u32,
    pub checkin_usb_s: u32,
    pub checkin_jitter_s: u32,
    pub min_redraw_s: u32,
    /// The local hour, 0–23, of the daily panel refresh. Stored only when changed, so the record stays readable by
    /// firmware from before it.
    #[serde(skip_serializing_if = "is_default_hour")]
    pub refresh_hour: u8,
    /// Draw the status line (battery, ID, revision, update time) over content. Stored only when off.
    #[serde(skip_serializing_if = "is_true")]
    pub status_line: bool,
    /// The refresh interval before `refresh_hour`, read from older records and then dropped.
    #[serde(rename = "maintenance_refresh_s", skip_serializing)]
    pub(crate) legacy_refresh_s: Option<u32>,
    pub maintenance_idle_s: u32,
    /// Development only: keep maintenance Wi-Fi and HTTP running instead of sleeping.
    pub stay_awake: bool,
    pub sounds: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            profiles: vec![],
            hostname: String::new(),
            admin_token: String::new(),
            power_mode: PowerMode::Auto,
            checkin_battery_s: 1800,
            checkin_usb_s: 60,
            checkin_jitter_s: 120,
            min_redraw_s: 1800,
            refresh_hour: DEFAULT_REFRESH_HOUR,
            status_line: true,
            legacy_refresh_s: None,
            maintenance_idle_s: 900,
            stay_awake: false,
            sounds: true,
        }
    }
}

const DEFAULT_REFRESH_HOUR: u8 = 3;

fn is_default_hour(hour: &u8) -> bool {
    *hour == DEFAULT_REFRESH_HOUR
}

fn is_true(value: &bool) -> bool {
    *value
}

fn bounded(s: &str, max: usize) -> bool {
    s.len() <= max && !s.contains('\0')
}

impl Settings {
    pub fn validate(&self) -> Result<()> {
        let profile_ok = |p: &Profile| {
            !p.ssid.is_empty()
                && bounded(&p.ssid, 32)
                && (8..=63).contains(&p.password.len())
                && bounded(&p.password, 63)
        };
        if self.profiles.len() > 3
            || !self.profiles.iter().all(profile_ok)
            || self
                .profiles
                .iter()
                .enumerate()
                .any(|(i, p)| self.profiles[..i].iter().any(|other| other.ssid == p.ssid))
            || (!self.hostname.is_empty()
                && (self.hostname.len() > 31 || !self.hostname.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')))
            || (!self.admin_token.is_empty()
                && (!(16..=128).contains(&self.admin_token.len())
                    || !self.admin_token.bytes().all(|b| b.is_ascii_graphic())))
            || !(10..=86400).contains(&self.checkin_battery_s)
            || !(10..=86400).contains(&self.checkin_usb_s)
            || self.checkin_jitter_s > 3600
            || self.min_redraw_s > 7 * 86400
            || self.refresh_hour > 23
            || !(60..=86400).contains(&self.maintenance_idle_s)
        {
            return Err(Error::Settings);
        }
        Ok(())
    }

    pub fn sanitized(&self) -> Result<Value> {
        let mut v = serde_json::to_value(self)?;
        if let Some(obj) = v.as_object_mut() {
            obj.remove("admin_token");
            // The record leaves defaults out; the page needs every value.
            obj.insert("refresh_hour".into(), self.refresh_hour.into());
            obj.insert("status_line".into(), self.status_line.into());
        }
        if let Some(profiles) = v["profiles"].as_array_mut() {
            for p in profiles {
                if let Some(obj) = p.as_object_mut() {
                    obj.remove("password");
                }
            }
        }
        Ok(v)
    }

    /// Partial update. Omitted passwords stay with the profile of the same SSID.
    pub fn patch(&self, bytes: &[u8]) -> Result<Self> {
        let mut update: Value = serde_json::from_slice(bytes)?;
        let mut base = serde_json::to_value(self)?;
        if let Some(profiles) = update.get_mut("profiles").and_then(Value::as_array_mut) {
            for profile in profiles {
                if let Some(old) = self.profiles.iter().find(|p| profile["ssid"] == p.ssid) {
                    let mut merged = serde_json::to_value(old)?;
                    merge(&mut merged, profile.take())?;
                    *profile = merged;
                }
            }
        }
        merge(&mut base, update)?;
        let result: Self = serde_json::from_value(base)?;
        result.validate()?;
        Ok(result)
    }

    /// Check-in interval for the configured power profile; Auto follows the charger's report of external power.
    pub fn checkin_s(&self, external: bool) -> u32 {
        match self.power_mode {
            PowerMode::Usb => self.checkin_usb_s,
            PowerMode::Auto if external => self.checkin_usb_s,
            PowerMode::Auto | PowerMode::Battery => self.checkin_battery_s,
        }
    }
}

fn merge(base: &mut Value, patch: Value) -> Result<()> {
    let Value::Object(map) = patch else {
        return Err(Error::Settings);
    };
    base.as_object_mut().ok_or(Error::Settings)?.extend(map);
    Ok(())
}
