// SPDX-License-Identifier: MIT
use super::*;
use crate::policy::Screen;
use std::{cell::RefCell, rc::Rc};

const ID: DeviceId = DeviceId([0, 17, 34, 51, 68, 85]);
const ADMIN: &str = "fictional-admin-token";

#[derive(Default)]
struct Memory {
    bytes: Vec<u8>,
    writes: usize,
    fail: bool,
}

impl Store for Rc<RefCell<Memory>> {
    fn replace(&mut self, bytes: &[u8]) -> Result<()> {
        let mut m = self.borrow_mut();
        if m.fail {
            return Err(Error::Storage);
        }
        m.bytes = bytes.to_vec();
        m.writes += 1;
        Ok(())
    }
}

#[derive(Default)]
struct Flash {
    slots: [Vec<u8>; 2],
    writes: usize,
    /// Corrupt the next write after this many bytes, as an interrupted transfer would.
    truncate: Option<usize>,
}

impl Slots for Rc<RefCell<Flash>> {
    fn write(&mut self, slot: u8, data: &[u8]) -> Result<()> {
        let mut f = self.borrow_mut();
        let keep = f.truncate.take().unwrap_or(data.len());
        f.slots[usize::from(slot)] = data[..keep].to_vec();
        f.writes += 1;
        Ok(())
    }
    fn read(&self, slot: u8, len: usize) -> Result<Vec<u8>> {
        let f = self.borrow();
        let data = &f.slots[usize::from(slot)];
        Ok(data.get(..len).unwrap_or(data).to_vec())
    }
}

type Test = Display<Rc<RefCell<Memory>>, Rc<RefCell<Flash>>>;

fn boot(memory: &Rc<RefCell<Memory>>, flash: &Rc<RefCell<Flash>>) -> Test {
    let record = memory.borrow().bytes.clone();
    Display::open(
        ID,
        memory.clone(),
        flash.clone(),
        (!record.is_empty()).then_some(record.as_slice()),
    )
    .unwrap()
}

fn fresh() -> (Rc<RefCell<Memory>>, Rc<RefCell<Flash>>, Test) {
    let memory = Rc::new(RefCell::new(Memory::default()));
    let flash = Rc::new(RefCell::new(Flash::default()));
    let display = boot(&memory, &flash);
    (memory, flash, display)
}

fn stream(seed: u8) -> (Vec<u8>, [u8; 32]) {
    let frame = screens::text_screen("TEST", &[format!("seed {seed}")]).unwrap();
    (frame.compress(), frame.fingerprint())
}

fn upload(revision: u64) -> Upload {
    Upload {
        format: 3,
        width: 800,
        height: 480,
        fingerprint: None,
        revision,
    }
}

fn call(d: &mut Test, method: &str, path: &str, query: &str, body: &[u8], token: &str, ap: bool) -> Response {
    d.handle(Request {
        method,
        path: &format!("/api/v1/{path}"),
        query,
        token,
        setup_ap: ap,
        body,
        uptime: 7,
        metrics: Value::Null,
    })
}

use serde_json::{Value, json};

#[test]
fn stores_verifies_and_survives_reboot() {
    let (memory, flash, mut d) = fresh();
    assert_eq!(d.content(0), Ok(None));
    let (bytes, fingerprint) = stream(1);
    let (frame, changed) = d
        .accept(
            &bytes,
            Upload {
                fingerprint: Some(fingerprint),
                ..upload(5)
            },
            1,
        )
        .unwrap();
    assert!(changed);
    assert_eq!(frame.fingerprint(), fingerprint);
    assert_eq!(d.stored().map(|s| (s.slot, s.revision)), Some((0, 5)));
    d.applied(fingerprint, Reason::Upload).unwrap();

    let mut again = boot(&memory, &flash);
    assert_eq!(again.content(0).unwrap().map(|f| f.fingerprint()), Some(fingerprint));
    assert_eq!(
        again.applied_state().map(|a| (a.revision, a.reason.as_str())),
        Some((5, "upload"))
    );
}

#[test]
fn equal_pixels_at_a_new_revision_do_not_rewrite() {
    let (_, flash, mut d) = fresh();
    let (bytes, fingerprint) = stream(1);
    d.accept(&bytes, upload(1), 1).unwrap();
    let (_, changed) = d.accept(&bytes, upload(2), 2).unwrap();
    assert!(!changed);
    assert_eq!(flash.borrow().writes, 1);
    assert_eq!(d.stored().map(|s| (s.revision, s.fingerprint)), Some((2, fingerprint)));
}

#[test]
fn replacement_alternates_slots_and_keeps_the_old_frame_on_failure() {
    let (memory, flash, mut d) = fresh();
    let (a, fa) = stream(1);
    let (b, fb) = stream(2);
    d.accept(&a, upload(1), 1).unwrap();
    d.accept(&b, upload(2), 2).unwrap();
    assert_eq!(d.stored().map(|s| s.slot), Some(1));

    // Interrupted slot write: read-back fails, the record still points at B.
    let (c, _) = stream(3);
    flash.borrow_mut().truncate = Some(100);
    assert_eq!(d.accept(&c, upload(3), 3).map(|_| ()), Err(Error::Storage));
    assert_eq!(d.content(4).unwrap().map(|f| f.fingerprint()), Some(fb));

    // Record write failure: the new slot was written but the record still names the old one.
    memory.borrow_mut().fail = true;
    assert_eq!(d.accept(&a, upload(4), 5).map(|_| ()), Err(Error::Storage));
    memory.borrow_mut().fail = false;
    let mut again = boot(&memory, &flash);
    assert_eq!(again.content(0).unwrap().map(|f| f.fingerprint()), Some(fb));
    assert_ne!(fa, fb);
}

#[test]
fn rejects_bad_streams() {
    let (_, flash, mut d) = fresh();
    let (bytes, fingerprint) = stream(1);
    let wrong = Upload {
        fingerprint: Some([0; 32]),
        ..upload(1)
    };
    assert_eq!(d.accept(&bytes, wrong, 1).map(|_| ()), Err(Error::Frame));
    assert_eq!(
        d.accept(&bytes[..bytes.len() - 3], upload(1), 1).map(|_| ()),
        Err(Error::Frame)
    );
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert_eq!(d.accept(&trailing, upload(1), 1).map(|_| ()), Err(Error::Frame));
    let mono = Upload {
        format: 1,
        width: 800,
        height: 480,
        fingerprint: None,
        revision: 1,
    };
    assert_eq!(d.accept(&bytes, mono, 1).map(|_| ()), Err(Error::Unsupported));
    assert_eq!(
        d.accept(&vec![0; MAX_STREAM + 1], upload(1), 1).map(|_| ()),
        Err(Error::TooLarge)
    );
    assert_eq!(flash.borrow().writes, 0);
    assert!(d.stored().is_none());
    assert_ne!(fingerprint, [0; 32]);
}

#[test]
fn detects_corrupt_slots_and_accepts_a_resend() {
    let (_, flash, mut d) = fresh();
    let (bytes, fingerprint) = stream(1);
    d.accept(&bytes, upload(1), 1).unwrap();
    flash.borrow_mut().slots[0][40] ^= 0xff;
    assert!(d.content(2).is_err());
    assert!(d.corrupt);
    // The same pixels must be rewritten even though the fingerprint matches the record.
    let (_, changed) = d.accept(&bytes, upload(1), 3).unwrap();
    assert!(changed);
    assert!(!d.corrupt);
    assert_eq!(d.content(4).unwrap().map(|f| f.fingerprint()), Some(fingerprint));
}

#[test]
fn rejects_tampered_or_foreign_records() {
    let (memory, flash, mut d) = fresh();
    d.accept(&stream(1).0, upload(1), 1).unwrap();
    let good = memory.borrow().bytes.clone();
    let tampered = String::from_utf8(good.clone())
        .unwrap()
        .replace("\"revision\":1", "\"revision\":2");
    assert_eq!(
        Display::open(ID, memory.clone(), flash.clone(), Some(tampered.as_bytes())).map(|_| ()),
        Err(Error::Integrity)
    );
    let other = DeviceId([9; 6]);
    assert_eq!(
        Display::open(other, memory.clone(), flash.clone(), Some(&good)).map(|_| ()),
        Err(Error::Version)
    );
}

#[test]
fn api_access_rules() {
    let (_, _, mut d) = fresh();
    assert_eq!(call(&mut d, "GET", "status", "", b"", "", false).status, 200);
    assert_eq!(call(&mut d, "GET", "settings", "", b"", "", false).status, 401);
    let admin = |d: &mut _, token, ap| {
        let status: Value = serde_json::from_slice(&call(d, "GET", "status", "", b"", token, ap).body).unwrap();
        status["admin"].as_bool()
    };
    assert_eq!(admin(&mut d, "", false), Some(false));
    assert_eq!(admin(&mut d, "", true), Some(true));
    // The setup AP administers until a token exists.
    let body = json!({"admin_token":ADMIN,"profiles":[{"ssid":"Example-Lab","password":"fictional-pass"}]});
    assert_eq!(
        call(&mut d, "PUT", "settings", "", body.to_string().as_bytes(), "", true).status,
        200
    );
    assert_eq!(call(&mut d, "GET", "settings", "", b"", "", true).status, 401);
    assert_eq!(admin(&mut d, "", true), Some(false));
    assert_eq!(admin(&mut d, "wrong-token-wrong-token", false), Some(false));
    assert_eq!(admin(&mut d, ADMIN, false), Some(true));
    assert_eq!(
        call(&mut d, "GET", "settings", "", b"", "wrong-token-wrong-token", false).status,
        403
    );
    let settings = call(&mut d, "GET", "settings", "", b"", ADMIN, false);
    let text = String::from_utf8(settings.body).unwrap();
    assert!(text.contains("Example-Lab") && !text.contains("fictional-pass") && !text.contains(ADMIN));
    // Omitted passwords are kept for the same SSID.
    let patch = json!({"profiles":[{"ssid":"Example-Lab"}],"stay_awake":true});
    assert_eq!(
        call(
            &mut d,
            "PUT",
            "settings",
            "",
            patch.to_string().as_bytes(),
            ADMIN,
            false
        )
        .status,
        200
    );
    assert!(d.settings().stay_awake);
    assert_eq!(d.settings().profiles[0].password, "fictional-pass");
    let invalid = json!({"maintenance_refresh_s":5});
    assert_eq!(
        call(
            &mut d,
            "PUT",
            "settings",
            "",
            invalid.to_string().as_bytes(),
            ADMIN,
            false
        )
        .status,
        422
    );
    let unknown = json!({"surprise":1});
    assert_eq!(
        call(
            &mut d,
            "PUT",
            "settings",
            "",
            unknown.to_string().as_bytes(),
            ADMIN,
            false
        )
        .status,
        400
    );
}

#[test]
fn api_frame_upload_queues_one_refresh() {
    let (_, _, mut d) = fresh();
    let (bytes, fingerprint) = stream(1);
    let query = format!(
        "format=3&width=800&height=480&revision=9&fingerprint={}",
        hex(&fingerprint)
    );
    let first = call(&mut d, "PUT", "frame", &query, &bytes, "", true);
    assert_eq!(first.status, 202);
    assert_eq!(first.action, Action::Show(Screen::Best, Reason::Upload));
    d.applied(fingerprint, Reason::Upload).unwrap();
    let second = call(&mut d, "PUT", "frame", &query, &bytes, "", true);
    assert_eq!((second.status, second.action), (200, Action::None));
    assert_eq!(
        call(&mut d, "PUT", "frame", "format=3&width=800", &bytes, "", true).status,
        400
    );
    assert_eq!(
        call(
            &mut d,
            "PUT",
            "frame",
            "format=3&width=800&height=480&height=1",
            &bytes,
            "",
            true
        )
        .status,
        400
    );
    assert_eq!(call(&mut d, "GET", "frame/data", "", b"", "", true).body, bytes);
    assert_eq!(call(&mut d, "GET", "frame/data", "", b"", "", false).status, 401);
    let status: Value = serde_json::from_slice(&call(&mut d, "GET", "status", "", b"", "", false).body).unwrap();
    assert_eq!(status["frame"]["revision"], 9);
    assert_eq!(status["applied"]["fingerprint"], hex(&fingerprint));
}

#[test]
fn api_actions_and_ota_url_rules() {
    let (_, _, mut d) = fresh();
    let refresh = call(&mut d, "POST", "refresh", "", br#"{"screen":"test-pattern"}"#, "", true);
    assert_eq!(refresh.action, Action::Show(Screen::TestPattern, Reason::Manual));
    assert_eq!(
        call(&mut d, "POST", "refresh", "", br#"{"screen":"x"}"#, "", true).status,
        422
    );
    assert_eq!(call(&mut d, "POST", "leave", "", b"", "", true).action, Action::Leave);
    let ota = call(
        &mut d,
        "POST",
        "ota",
        "",
        br#"{"url":"http://192.0.2.1/display.bin"}"#,
        "",
        true,
    );
    assert_eq!(ota.action, Action::Ota("http://192.0.2.1/display.bin".into()));
    assert_eq!(
        call(&mut d, "POST", "ota", "", br#"{"url":"https://u@x/"}"#, "", true).status,
        422
    );
    assert_eq!(call(&mut d, "DELETE", "frame", "", b"", "", true).status, 404);
}

#[test]
fn versions() {
    assert!(ota_allowed("0.1.0", "0.1.0"));
    assert!(ota_allowed("0.1.0", "0.2.0"));
    assert!(!ota_allowed("0.2.0", "0.1.9"));
    assert!(!ota_allowed("0.1.0", "0.1.0-dev"));
}
