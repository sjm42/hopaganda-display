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
    Restart,
    /// Leave maintenance and return to the sleep cycle.
    Leave,
    /// Check in with the bound relay now, staying in maintenance.
    CheckIn,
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

fn matches_token(input: &str, expected: &str) -> bool {
    !expected.is_empty()
        && input.len() == expected.len()
        && input
            .bytes()
            .zip(expected.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

impl Error {
    fn status(self) -> u16 {
        match self {
            Self::Malformed => 400,
            Self::Unauthorized => 401,
            Self::Forbidden => 403,
            Self::NotFound => 404,
            Self::Integrity | Self::Version => 409,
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
            Response {
                status: e.status(),
                body: json!({"ok":false,"error":format!("{e:?}")}).to_string().into_bytes(),
                action: Action::None,
            }
        })
    }

    /// Public status. `admin` tells the page whether the presented token (or an open setup AP) grants access.
    fn status_value(&self, r: &Request<'_>, admin: bool) -> Value {
        let s = &self.state.settings;
        json!({
            "firmware":VERSION, "build":self.build.map(|b| hex(&b)),
            "device":self.id.to_string(), "model":crate::MODEL, "uptime_s":r.uptime,
            "frame":self.state.frame.as_ref().map(|f| json!({"revision":f.revision,"bytes":f.bytes,
                "fingerprint":hex(&f.fingerprint)})),
            "corrupt":self.corrupt,
            "applied":self.state.applied.as_ref().map(|a| json!({"revision":a.revision,"reason":a.reason,
                "fingerprint":hex(&a.fingerprint)})),
            "relay":self.state.relay.as_ref().map(|b| json!({"id":b.relay,"address":b.address_text()})),
            "admin_required":!s.admin_token.is_empty(), "admin":admin, "setup_ap":r.setup_ap, "system":r.metrics
        })
    }

    fn route(&mut self, r: Request<'_>) -> Result<Response> {
        let path = r.path.strip_prefix("/api/v1/").ok_or(Error::NotFound)?;
        let route = (r.method, path);
        if r.body.len() > body_limit(r.method, r.path) {
            return Err(Error::TooLarge);
        }
        let s = &self.state.settings;
        let admin = matches_token(r.token, &s.admin_token) || r.setup_ap && s.admin_token.is_empty();
        if route != ("GET", "status") && !admin {
            return Err(if r.token.is_empty() {
                Error::Unauthorized
            } else {
                Error::Forbidden
            });
        }
        let mut action = Action::None;
        let mut status = 200;
        let value = match route {
            ("GET", "status") => self.status_value(&r, admin),
            ("GET", "events") => json!(self.events),
            ("GET", "settings") => s.sanitized()?,
            ("PUT", "settings") => {
                let updated = s.patch(r.body)?;
                let mut next = self.state.clone();
                next.settings = updated;
                self.commit(next)?;
                self.event(r.uptime, "Settings saved");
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
                if !matches_token(r.token, &s.admin_token) && !r.setup_ap {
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
