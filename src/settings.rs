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
    /// External power detection is not implemented yet, so Auto behaves as Battery.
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
    pub maintenance_refresh_s: u32,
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
            maintenance_refresh_s: 86400,
            maintenance_idle_s: 900,
            stay_awake: false,
            sounds: true,
        }
    }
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
            || !(3600..=7 * 86400).contains(&self.maintenance_refresh_s)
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

    /// Check-in interval for the configured power profile.
    pub fn checkin_s(&self) -> u32 {
        match self.power_mode {
            PowerMode::Usb => self.checkin_usb_s,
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
