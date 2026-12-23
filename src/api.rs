// SPDX-License-Identifier: MIT
//! Maintenance REST API. Runs only while maintenance Wi-Fi is up.
use crate::{
    Display, Error, MAX_STREAM, Result, Slots, Store, Upload, VERSION, hex,
    policy::{Reason, Screen},
};
use serde::Deserialize;
use serde_json::{Value, json};

pub struct Request<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub token: &'a str,
    /// The request arrived on the display's own setup access point.
    pub setup_ap: bool,
    pub body: &'a [u8],
    pub uptime: u64,
    pub metrics: Value,
}

#[derive(PartialEq, Debug)]
pub enum Action {
    None,
    /// Physically refresh the panel with a screen.
    Show(Screen, Reason),
    Identify,
    /// An administrator says that the panel is an E1002's.
    PanelE1002,
    Restart,
    /// Leave maintenance and return to the sleep cycle.
    Leave,
    /// Check in with the bound relay now, staying in maintenance.
    CheckIn,
    /// Tell the bound relay what changed, such as settings, with a quiet check-in.
    Report,
    Ota(String),
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub action: Action,
}

pub fn body_limit(method: &str, path: &str) -> usize {
    if method == "PUT" && path == "/api/v1/frame" {
        MAX_STREAM
    } else {
        16384
    }
}

impl Error {
    fn status(self) -> u16 {
        match self {
            Self::Malformed => 400,
            Self::Unauthorized => 401,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::Integrity | Self::Version | Self::SettingsManaged => 409,
            Self::TooLarge => 413,
            Self::Settings | Self::Unsupported | Self::Frame => 422,
            Self::Storage => 500,
            Self::Busy => 503,
        }
    }
}

fn parse_hex32(value: &str) -> Result<[u8; 32]> {
    if value.len() != 64 {
        return Err(Error::Malformed);
    }
    let mut out = [0; 32];
    for (byte, pair) in out.iter_mut().zip(value.as_bytes().chunks(2)) {
        let digits = std::str::from_utf8(pair).map_err(|_| Error::Malformed)?;
        *byte = u8::from_str_radix(digits, 16).map_err(|_| Error::Malformed)?;
    }
    Ok(out)
}

/// `format`, `width` and `height` are required; `fingerprint` and `revision` are optional.
pub fn parse_upload(query: &str) -> Result<Upload> {
    let mut upload = Upload::default();
    let mut seen = [false; 5];
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').ok_or(Error::Malformed)?;
        let index = ["format", "width", "height", "fingerprint", "revision"]
            .iter()
            .position(|k| *k == key)
            .ok_or(Error::Malformed)?;
        if std::mem::replace(&mut seen[index], true) {
            return Err(Error::Malformed);
        }
        let number = || value.parse::<u64>().map_err(|_| Error::Malformed);
        match index {
            0 => upload.format = u8::try_from(number()?).map_err(|_| Error::Malformed)?,
            1 => upload.width = u16::try_from(number()?).map_err(|_| Error::Malformed)?,
            2 => upload.height = u16::try_from(number()?).map_err(|_| Error::Malformed)?,
            3 => upload.fingerprint = Some(parse_hex32(&value.to_ascii_lowercase())?),
            _ => upload.revision = number()?,
        }
    }
    if !(seen[0] && seen[1] && seen[2]) {
        return Err(Error::Malformed);
    }
    Ok(upload)
}

impl<S: Store, F: Slots> Display<S, F> {
    pub fn handle(&mut self, req: Request<'_>) -> Response {
        let uptime = req.uptime;
        self.route(req).unwrap_or_else(|e| {
            if e == Error::Storage {
                self.event(uptime, "Storage error");
            }
            let message = if e == Error::SettingsManaged {
                "The relay's administrator manages this display's settings.".to_string()
            } else {
                format!("{e:?}")
            };
            Response {
                status: e.status(),
                body: json!({"ok":false,"error":message}).to_string().into_bytes(),
                action: Action::None,
            }
        })
    }

    /// Whether `token` is the admin token in effect. Remembers recent answers: a hashed token takes a tenth of a
    /// second to check.
    fn token_grants(&mut self, token: &str) -> bool {
        if token.is_empty() {
            return false;
        }
        let key = crate::digest(token.as_bytes());
        if let Some(&(_, admin)) = self.tokens.iter().find(|(k, _)| *k == key) {
            return admin;
        }
        let admin = self.settings().admin_token.is_some_and(|t| t.verify(token));
        if self.tokens.len() >= 8 {
            self.tokens.remove(0);
        }
        self.tokens.push((key, admin));
        admin
    }

    /// Public status. `admin` tells the page whether the presented token (or an open setup AP) grants access.
    fn status_value(&self, r: &Request<'_>, admin: bool) -> Value {
        let s = self.settings();
        json!({
            "firmware":VERSION, "build":self.build.map(|b| hex(&b)),
            "device":self.id.to_string(), "name":self.relay_name(), "model":crate::MODEL, "uptime_s":r.uptime,
            "frame":self.state.frame.as_ref().map(|f| json!({"revision":f.revision,"bytes":f.bytes,
                "fingerprint":hex(&f.fingerprint)})),
            "corrupt":self.corrupt,
            "applied":self.state.applied.as_ref().map(|a| json!({"revision":a.revision,"reason":a.reason,
                "fingerprint":hex(&a.fingerprint)})),
            "relay":self.state.relay.as_ref().map(|b| json!({"id":b.relay,"address":b.address_text()})),
            "admin_required":s.admin_token.is_some(), "admin":admin, "setup_ap":r.setup_ap,
            "settings_managed":self.state.settings_managed, "system":r.metrics
        })
    }

    fn route(&mut self, r: Request<'_>) -> Result<Response> {
        let path = r.path.strip_prefix("/api/v1/").ok_or(Error::NotFound)?;
        let route = (r.method, path);
        if r.body.len() > body_limit(r.method, r.path) {
            return Err(Error::TooLarge);
        }
        let authenticated = self.token_grants(r.token);
        let admin = authenticated || r.setup_ap && self.settings().admin_token.is_none();
        if route != ("GET", "status") && !admin {
            return Err(if r.token.is_empty() {
                Error::Unauthorized
            } else {
                Error::Forbidden
            });
        }
        if self.state.settings_managed && matches!(route, ("PUT", "settings") | ("POST", "settings/inherit")) {
            return Err(Error::SettingsManaged);
        }
        let mut action = Action::None;
        let mut status = 200;
        let value = match route {
            ("GET", "status") => self.status_value(&r, admin),
            ("GET", "events") => json!(self.events),
            ("GET", "settings") => crate::settings::page(
                &self.state.settings,
                self.state.relay_settings.as_ref(),
                self.state.settings_managed,
            ),
            ("PUT", "settings") => {
                let relay = self.state.relay_settings.as_ref();
                let updated = crate::settings::patch(&self.state.settings, relay, r.body, || self.store.salt())?;
                let mut next = self.state.clone();
                next.settings = updated;
                self.commit(next)?;
                self.event(r.uptime, "Settings saved");
                action = Action::Report;
                json!({"ok":true})
            }
            ("POST", "settings/inherit") => {
                // `{"fields": [...]}` inherits those fields again; no body inherits all of them.
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Inherit {
                    fields: Vec<String>,
                }
                let fields = if r.body.is_empty() {
                    Vec::new()
                } else {
                    serde_json::from_slice::<Inherit>(r.body)?
                        .fields
                        .iter()
                        .map(|name| hopaganda_proto::settings::Field::from_name(name).ok_or(Error::Malformed))
                        .collect::<Result<Vec<_>>>()?
                };
                let mut next = self.state.clone();
                next.settings = crate::settings::inherit(&self.state.settings, &fields);
                self.commit(next)?;
                self.event(r.uptime, "Settings inherited");
                action = Action::Report;
                json!({"ok":true})
            }
            ("GET", "frame") => json!({"stored":self.state.frame.as_ref().map(|f| json!({"revision":f.revision,
                "bytes":f.bytes,"fingerprint":hex(&f.fingerprint)})),"corrupt":self.corrupt}),
            ("GET", "frame/data") => {
                // The stored zlib stream exactly as verified, for previews and debugging.
                let stored = self.state.frame.clone().ok_or(Error::NotFound)?;
                return Ok(Response {
                    status,
                    body: self.slots.read(stored.slot, stored.bytes as usize)?,
                    action,
                });
            }
            ("PUT", "frame") => {
                let upload = parse_upload(r.query)?;
                let (frame, changed) = self.accept(r.body, upload, r.uptime)?;
                let fingerprint = frame.fingerprint();
                let shown = self
                    .state
                    .applied
                    .as_ref()
                    .is_some_and(|a| a.fingerprint == fingerprint);
                if changed || !shown {
                    action = Action::Show(Screen::Best, Reason::Upload);
                    status = 202;
                }
                let revision = self.state.frame.as_ref().map_or(0, |f| f.revision);
                json!({"ok":true,"state":"transferred","changed":changed,"refresh":status==202,
                    "revision":revision,"fingerprint":hex(&fingerprint)})
            }
            ("POST", "refresh") => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Refresh {
                    screen: String,
                }
                let screen = if r.body.is_empty() {
                    Screen::Best
                } else {
                    match serde_json::from_slice::<Refresh>(r.body)?.screen.as_str() {
                        "content" => Screen::Best,
                        "diagnostics" => Screen::Diagnostics,
                        "test-pattern" => Screen::TestPattern,
                        _ => return Err(Error::Unsupported),
                    }
                };
                action = Action::Show(screen, Reason::Manual);
                status = 202;
                json!({"queued":true})
            }
            ("PUT", "panel") => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Panel {
                    model: String,
                }
                if serde_json::from_slice::<Panel>(r.body)?.model != "E1002" {
                    return Err(Error::Unsupported);
                }
                action = Action::PanelE1002;
                status = 202;
                json!({"queued":true})
            }
            ("POST", "identify") | ("POST", "restart") | ("POST", "leave") => {
                action = match path {
                    "identify" => Action::Identify,
                    "restart" => Action::Restart,
                    _ => Action::Leave,
                };
                status = 202;
                json!({"queued":true})
            }
            ("POST", "checkin") => {
                if self.state.relay.is_none() {
                    return Err(Error::NotFound);
                }
                action = Action::CheckIn;
                status = 202;
                json!({"queued":true})
            }
            ("POST", "ota") => {
                if !authenticated && !r.setup_ap {
                    return Err(Error::Forbidden);
                }
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Update {
                    url: String,
                }
                let update: Update = serde_json::from_slice(r.body)?;
                if !update.url.starts_with("http://")
                    || update.url.len() > 512
                    || !update.url.bytes().all(|b| b.is_ascii_graphic())
                    || update.url.contains('@')
                {
                    return Err(Error::Settings);
                }
                action = Action::Ota(update.url);
                status = 202;
                json!({"queued":true})
            }
            _ => return Err(Error::NotFound),
        };
        Ok(Response {
            status,
            body: serde_json::to_vec(&value)?,
            action,
        })
    }
}

/// Accept equal versions for development reflashing. Reject non-release strings.
pub fn ota_allowed(current: &str, candidate: &str) -> bool {
    fn version(s: &str) -> Option<[u32; 3]> {
        let mut fields = s.split('.');
        let mut parts = [0; 3];
        for part in &mut parts {
            let field = fields.next()?;
            if !field.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *part = field.parse().ok()?;
        }
        fields.next().is_none().then_some(parts)
    }
    version(current).zip(version(candidate)).is_some_and(|(a, b)| b >= a)
}
