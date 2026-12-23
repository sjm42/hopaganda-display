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
    salts: u8,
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
    fn salt(&mut self) -> [u8; 16] {
        let mut m = self.borrow_mut();
        m.salts += 1;
        [m.salts; 16]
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
fn settings_records_stay_compatible_both_ways() {
    use crate::settings::Local;
    // A record from before the daily refresh hour carries the old interval: it loads, and the key is dropped.
    let old: Local = serde_json::from_str(r#"{"maintenance_refresh_s":86400,"sounds":false}"#).unwrap();
    let effective = settings::effective(&old, None);
    assert_eq!(
        (effective.refresh_hour, effective.status_line, effective.sounds),
        (3, true, false)
    );
    let written = serde_json::to_value(&old).unwrap();
    // Only local values are written, so firmware from before these fields reads defaults for the rest.
    assert_eq!(written, serde_json::json!({"sounds": false}));
    // The settings page always gets every value, defaults included, and where each comes from.
    let page = settings::page(&old, None, false);
    assert_eq!(
        (page["refresh_hour"].as_u64(), page["status_line"].as_bool()),
        (Some(3), Some(true))
    );
    assert_eq!(page["sources"]["sounds"], "local");
    assert_eq!(page["sources"]["refresh_hour"], "default");
    assert_eq!(page["relay_settings"], false);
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
    let invalid = json!({"refresh_hour":24});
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
    let panel = call(&mut d, "PUT", "panel", "", br#"{"model":"E1002"}"#, "", true);
    assert_eq!(panel.action, Action::PanelE1002);
    let other = call(&mut d, "PUT", "panel", "", br#"{"model":"E1001"}"#, "", true);
    assert_eq!((other.status, other.action), (422, Action::None));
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

mod relay_link {
    use super::*;
    use crate::link::{OfferPlan, Outcome, Transfer, passkey, passkey_text};
    use crate::policy::Start;
    use hopaganda_proto::link::{self, Reject, Request as LinkRequest, Response as LinkResponse, Status};

    const RELAY: DeviceId = DeviceId([0x0a, 0x1b, 0x2c, 0x3d, 0x4e, 0x5f]);
    const PEER: ([u8; 6], bool) = ([0x0a, 0x1b, 0x2c, 0x3d, 0x4e, 0x61], false);

    fn answer(relay: DeviceId, status: Status) -> Vec<u8> {
        link::encode_response(&LinkResponse::Welcome {
            relay,
            status,
            utc_ms: None,
            utc_offset_min: None,
            settings: None,
        })
        .unwrap()
    }

    #[test]
    fn hello_describes_this_display_and_its_frames() {
        let (_, _, mut d) = fresh();
        let bytes = d.hello(crate::link::start(Start::PowerOn), Some(-70)).unwrap();
        let Ok(LinkRequest::Hello(hello)) = link::decode_request(&bytes) else {
            panic!("not a hello")
        };
        assert_eq!(hello.display, ID);
        assert_eq!((hello.width, hello.height, hello.format), (800, 480, 3));
        assert_eq!(
            (hello.stored, hello.applied, hello.start),
            (None, None, link::Start::PowerUp)
        );
        assert_eq!(hello.relay_rssi_dbm, Some(-70));
        assert_eq!(hello.build, None);
        d.build = Some([0x5a; 32]);

        let (stream, fingerprint) = stream(1);
        d.accept(&stream, upload(5), 0).unwrap();
        d.applied(fingerprint, Reason::Upload).unwrap();
        let bytes = d.hello(crate::link::start(Start::Timer), None).unwrap();
        let Ok(LinkRequest::Hello(hello)) = link::decode_request(&bytes) else {
            panic!("not a hello")
        };
        assert_eq!(
            hello.stored.map(|s| (s.revision, s.fingerprint)),
            Some((5, fingerprint))
        );
        assert_eq!(hello.applied.map(|s| s.revision), Some(5));
        assert_eq!(hello.start, link::Start::Timer);
        assert_eq!(hello.build, Some([0x5a; 32]));
        // A corrupt stored frame is not offered as current.
        d.corrupt = true;
        let bytes = d.hello(crate::link::start(Start::Timer), None).unwrap();
        let Ok(LinkRequest::Hello(hello)) = link::decode_request(&bytes) else {
            panic!("not a hello")
        };
        assert_eq!(hello.stored, None);
    }

    #[test]
    fn relay_time_sets_an_unset_or_drifted_clock() {
        let welcome = |utc_ms| {
            link::encode_response(&LinkResponse::Welcome {
                relay: RELAY,
                status: Status::Known,
                utc_ms,
                utc_offset_min: None,
                settings: None,
            })
            .unwrap()
        };
        let relay = 1_765_000_000_123;
        // A clock counting from power-up takes the relay's time.
        assert_eq!(
            crate::link::clock_correction(&welcome(Some(relay)), 42_000),
            Some((relay, relay as i64 - 42_000))
        );
        // A set clock within two seconds stays; a drifted one is corrected either way.
        assert_eq!(crate::link::clock_correction(&welcome(Some(relay)), relay - 1999), None);
        assert_eq!(crate::link::clock_correction(&welcome(Some(relay)), relay + 1999), None);
        assert_eq!(
            crate::link::clock_correction(&welcome(Some(relay)), relay + 2000),
            Some((relay, -2000))
        );
        // No time, an implausible time or another answer changes nothing.
        assert_eq!(crate::link::clock_correction(&welcome(None), 42_000), None);
        // The offset shown in maintenance needs both clocks set.
        assert_eq!(crate::link::relay_offset(&welcome(Some(relay)), relay - 400), Some(400));
        assert_eq!(crate::link::relay_offset(&welcome(Some(relay)), 42_000), None);
        assert_eq!(crate::link::clock_correction(&welcome(Some(5_000)), 42_000), None);
        let current = link::encode_response(&LinkResponse::Current).unwrap();
        assert_eq!(crate::link::clock_correction(&current, 42_000), None);
    }

    #[test]
    fn utc_text_is_a_civil_date() {
        // Expected values from an independent calendar library.
        assert_eq!(crate::link::utc_text(1_765_000_000), "2025-12-06 05:46:40 UTC");
        assert_eq!(crate::link::utc_text(951_782_400), "2000-02-29 00:00:00 UTC");
        assert_eq!(crate::link::utc_text(1_798_675_199), "2026-12-30 23:59:59 UTC");
    }

    #[test]
    fn enrollment_binds_and_survives_reboot() {
        let (memory, flash, mut d) = fresh();
        // A check-in answer cannot bind an unpaired display.
        assert_eq!(
            d.link_answer(&answer(RELAY, Status::Known), PEER, false, 1, true),
            Ok(Outcome::Unexpected)
        );
        assert_eq!(
            d.link_answer(&answer(RELAY, Status::Enrolled), PEER, false, 1, true),
            Ok(Outcome::Unexpected)
        );
        assert!(d.binding().is_none());
        assert_eq!(
            d.link_answer(&answer(RELAY, Status::Enrolled), PEER, true, 2, true),
            Ok(Outcome::Enrolled)
        );
        let rebooted = boot(&memory, &flash);
        let binding = rebooted.binding().unwrap();
        assert_eq!(
            (binding.relay.as_str(), binding.address, binding.random),
            ("0a1b2c3d4e5f", PEER.0, false)
        );
        assert_eq!(binding.address_text(), "0a:1b:2c:3d:4e:61");
        assert!(rebooted.diagnostics(&[]).contains(&"Relay 0a1b2c3d4e5f".to_string()));
        let status: Value =
            serde_json::from_slice(&call(&mut boot(&memory, &flash), "GET", "status", "", b"", "", false).body)
                .unwrap();
        assert_eq!(status["relay"]["id"], "0a1b2c3d4e5f");
    }

    #[test]
    fn only_the_bound_relay_can_remove_the_display() {
        let (_, _, mut d) = fresh();
        d.link_answer(&answer(RELAY, Status::Enrolled), PEER, true, 1, true)
            .unwrap();
        // A second enrollment answer does not rebind.
        let other = DeviceId([9; 6]);
        assert_eq!(
            d.link_answer(&answer(other, Status::Enrolled), PEER, true, 2, true),
            Ok(Outcome::Unexpected)
        );
        assert_eq!(
            d.link_answer(&answer(RELAY, Status::Known), PEER, false, 3, true),
            Ok(Outcome::Known)
        );
        // Another relay ID, or the right ID from another address, changes nothing.
        assert_eq!(
            d.link_answer(&answer(other, Status::Removed), PEER, false, 4, true),
            Ok(Outcome::Unexpected)
        );
        let elsewhere = ([2, 0, 0, 0, 0, 1], true);
        assert_eq!(
            d.link_answer(&answer(RELAY, Status::Removed), elsewhere, false, 4, true),
            Ok(Outcome::Unexpected)
        );
        let unknown = link::encode_response(&LinkResponse::Rejected(Reject::Unknown)).unwrap();
        assert_eq!(
            d.link_answer(&unknown, PEER, false, 5, true),
            Ok(Outcome::Rejected(Reject::Unknown))
        );
        assert_eq!(d.link_answer(b"\x01\x07", PEER, false, 5, true), Err(Error::Malformed));
        assert!(d.binding().is_some());
        assert_eq!(
            d.link_answer(&answer(RELAY, Status::Removed), PEER, false, 6, true),
            Ok(Outcome::Removed)
        );
        assert!(d.binding().is_none());
    }

    #[test]
    fn a_failed_record_write_keeps_the_display_unpaired() {
        let (memory, _, mut d) = fresh();
        memory.borrow_mut().fail = true;
        assert_eq!(
            d.link_answer(&answer(RELAY, Status::Enrolled), PEER, true, 1, true),
            Err(Error::Storage)
        );
        assert!(d.binding().is_none());
    }

    #[test]
    fn unbound_records_keep_the_earlier_layout() {
        let (memory, _, mut d) = fresh();
        d.unbind(0).unwrap();
        let (stream, _) = stream(2);
        d.accept(&stream, upload(1), 0).unwrap();
        assert!(!String::from_utf8_lossy(&memory.borrow().bytes).contains("relay"));
    }

    #[test]
    fn codes_are_six_digits_without_bias() {
        assert_eq!(passkey(0), Some(0));
        assert_eq!(passkey(1_234_567), Some(234_567));
        assert_eq!(passkey(u32::MAX), None);
        assert_eq!(passkey(u32::MAX - u32::MAX % 1_000_000 - 1), Some(999_999));
        assert_eq!(passkey_text(42), "000 042");
        assert_eq!(passkey_text(123_456), "123 456");
    }
    fn offer_for(seed: u8, revision: u64) -> (Vec<u8>, link::FrameOffer) {
        let (bytes, fingerprint) = stream(seed);
        let offer = link::FrameOffer {
            revision,
            fingerprint,
            format: 3,
            width: 800,
            height: 480,
            bytes: bytes.len() as u32,
        };
        (bytes, offer)
    }

    #[test]
    fn a_delivered_frame_is_stored_like_an_upload() {
        let (memory, flash, mut d) = fresh();
        let (bytes, offer) = offer_for(3, 9);
        assert_eq!(d.plan_offer(&offer), OfferPlan::Fetch);
        let mut transfer = Transfer::new(offer).unwrap();
        // Chunks must arrive in order and stay within the offer.
        assert_eq!(transfer.push(1, &bytes[1..2]), Err(Error::Malformed));
        while let Some(offset) = transfer.next() {
            let start = offset as usize;
            let end = bytes.len().min(start + 480);
            transfer.push(offset, &bytes[start..end]).unwrap();
        }
        assert_eq!(transfer.push(bytes.len() as u32, &[0]), Err(Error::Malformed));
        let (frame, state) = d.deliver(transfer, 1).unwrap();
        assert_eq!((state.revision, state.fingerprint), (9, frame.fingerprint()));
        let rebooted = boot(&memory, &flash);
        assert_eq!(rebooted.stored().map(|s| s.revision), Some(9));
        // The same pixels at a new revision are adopted without a transfer.
        let adopted = link::FrameOffer { revision: 10, ..offer };
        assert_eq!(d.plan_offer(&adopted), OfferPlan::Adopt);
        let writes = flash.borrow().writes;
        assert_eq!(d.adopt(&adopted).map(|s| s.revision), Ok(10));
        assert_eq!(flash.borrow().writes, writes);
        assert_eq!(d.stored().map(|s| s.revision), Some(10));
    }

    #[test]
    fn bad_offers_and_streams_change_nothing() {
        let (_, _, mut d) = fresh();
        let (bytes, offer) = offer_for(4, 2);
        assert_eq!(
            d.plan_offer(&link::FrameOffer { width: 480, ..offer }),
            OfferPlan::Refuse
        );
        assert_eq!(
            d.plan_offer(&link::FrameOffer {
                bytes: 300_000,
                ..offer
            }),
            OfferPlan::Refuse
        );
        assert_eq!(d.adopt(&offer), Err(Error::Frame));
        // Complete but wrong bytes fail verification and store nothing.
        let mut transfer = Transfer::new(offer).unwrap();
        let mut wrong = bytes.clone();
        wrong[bytes.len() / 2] ^= 0xff;
        transfer.push(0, &wrong).unwrap();
        assert!(d.deliver(transfer, 1).is_err());
        assert!(d.stored().is_none());
        // An incomplete stream is refused.
        let mut partial = Transfer::new(offer).unwrap();
        partial.push(0, &bytes[..10]).unwrap();
        assert_eq!(d.deliver(partial, 1).err(), Some(Error::Malformed));
    }

    #[test]
    fn check_in_from_the_web_page_needs_a_relay() {
        let (_, _, mut d) = fresh();
        assert_eq!(call(&mut d, "POST", "checkin", "", b"", "", true).status, 404);
        d.link_answer(&answer(RELAY, Status::Enrolled), PEER, true, 1, true)
            .unwrap();
        let r = call(&mut d, "POST", "checkin", "", b"", "", true);
        assert_eq!((r.status, r.action), (202, Action::CheckIn));
        assert_eq!(call(&mut d, "POST", "checkin", "", b"", "", false).status, 401);
    }

    #[test]
    fn removal_drops_the_relay_content() {
        let (memory, flash, mut d) = fresh();
        d.link_answer(&answer(RELAY, Status::Enrolled), PEER, true, 1, true)
            .unwrap();
        let (bytes, offer) = offer_for(5, 3);
        let mut transfer = Transfer::new(offer).unwrap();
        transfer.push(0, &bytes).unwrap();
        let (_, state) = d.deliver(transfer, 1).unwrap();
        d.applied(state.fingerprint, Reason::Delivery).unwrap();
        assert_eq!(
            d.link_answer(&answer(RELAY, Status::Removed), PEER, false, 2, true),
            Ok(Outcome::Removed)
        );
        let rebooted = boot(&memory, &flash);
        assert!(rebooted.binding().is_none() && rebooted.stored().is_none() && rebooted.applied_state().is_none());
    }
}

mod relay_settings {
    use super::*;
    use crate::link::Outcome;
    use hopaganda_proto::{
        link::{self, Response as LinkResponse, Status},
        settings::{DisplaySettings, Field, Profile, TokenHash},
    };

    const RELAY: DeviceId = DeviceId([0x0a, 0x1b, 0x2c, 0x3d, 0x4e, 0x5f]);
    const PEER: ([u8; 6], bool) = ([0x0a, 0x1b, 0x2c, 0x3d, 0x4e, 0x61], false);
    const RELAY_TOKEN: &str = "relay-display-token";

    fn relay_record() -> DisplaySettings {
        DisplaySettings {
            profiles: Some(vec![Profile {
                ssid: "Site".into(),
                password: "site-secret".into(),
            }]),
            admin_token: Some(TokenHash::new(RELAY_TOKEN, [7; 16])),
            sounds: Some(false),
            hostname: Some("lobby_sign.example".into()),
            ..DisplaySettings::defaults()
        }
    }

    fn settings_answer(record: &DisplaySettings) -> Vec<u8> {
        link::encode_response(&LinkResponse::Settings(&record.encode().unwrap())).unwrap()
    }

    fn page(d: &mut Test, token: &str) -> Value {
        serde_json::from_slice(&call(d, "GET", "settings", "", b"", token, true).body).unwrap()
    }

    fn put(d: &mut Test, token: &str, body: Value) -> u16 {
        call(d, "PUT", "settings", "", body.to_string().as_bytes(), token, true).status
    }

    fn welcome(status: Status, settings: Option<link::SettingsOffer>) -> Vec<u8> {
        link::encode_response(&LinkResponse::Welcome {
            relay: RELAY,
            status,
            utc_ms: None,
            utc_offset_min: None,
            settings,
        })
        .unwrap()
    }

    fn offer(d: &Test, managed: bool, reset_local: bool) -> link::SettingsOffer {
        link::SettingsOffer {
            fingerprint: d.settings_state().fingerprint.unwrap_or([1; 32]),
            reset_local,
            maintenance: false,
            managed,
        }
    }

    fn joined() -> (Rc<RefCell<Memory>>, Rc<RefCell<Flash>>, Test) {
        let (memory, flash, mut d) = fresh();
        let welcome = link::encode_response(&LinkResponse::Welcome {
            relay: RELAY,
            status: Status::Enrolled,
            utc_ms: None,
            utc_offset_min: None,
            settings: Some(link::SettingsOffer {
                fingerprint: [1; 32],
                reset_local: false,
                maintenance: false,
                managed: false,
            }),
        })
        .unwrap();
        assert_eq!(d.link_answer(&welcome, PEER, true, 1, true), Ok(Outcome::Enrolled));
        (memory, flash, d)
    }

    #[test]
    fn a_display_with_firmware_defaults_inherits_everything() {
        let (memory, flash, mut d) = joined();
        let offer = crate::link::settings_offer(&settings_answer(&relay_record())).is_none();
        assert!(offer, "only Welcome names settings");
        let want = link::SettingsOffer {
            fingerprint: hopaganda_proto::settings::fingerprint(&relay_record().encode().unwrap()),
            reset_local: false,
            maintenance: false,
            managed: false,
        };
        assert!(d.settings_wanted(&want));
        d.take_relay_settings(&settings_answer(&relay_record()), 2).unwrap();
        assert!(!d.settings_wanted(&want));
        let s = d.settings();
        assert_eq!((s.sounds, s.hostname.as_str()), (false, "lobby_sign.example"));
        assert_eq!(s.profiles[0].password, "site-secret");
        assert_eq!(d.settings_state().local, 0);
        assert_eq!(d.settings_state().fingerprint, Some(want.fingerprint));
        assert_eq!(d.settings_source(Field::Sounds), Source::Relay);
        // The relay's name is the record's hostname, shown with the ID on the public status, even after the display
        // sets a hostname of its own.
        assert_eq!(d.relay_name(), Some("lobby_sign.example"));
        let local = "bench_main.maintenance-longname";
        assert_eq!(local.len(), hopaganda_proto::settings::MAX_HOSTNAME_BYTES);
        assert_eq!(put(&mut d, RELAY_TOKEN, json!({"hostname":local})), 200);
        let status: Value = serde_json::from_slice(&call(&mut d, "GET", "status", "", b"", "", false).body).unwrap();
        assert_eq!(
            (status["name"].as_str(), status["device"].as_str()),
            (Some("lobby_sign.example"), Some("001122334455"))
        );
        assert_eq!(d.settings().hostname, local);
        // Every field without a local value comes from the relay, which sends every field.
        let shown = page(&mut d, RELAY_TOKEN);
        assert_eq!(shown["sources"]["checkin_battery_s"], "relay");
        assert_eq!(shown["admin_token"], true);
        assert!(!shown.to_string().contains("site-secret"));
        // The relay's admin token now guards the page, and the setup AP no longer opens it.
        assert_eq!(call(&mut d, "GET", "settings", "", b"", "", true).status, 401);
        assert_eq!(
            call(&mut d, "GET", "settings", "", b"", "wrong-token-wrong", true).status,
            403
        );
        // It survives a restart, and Hello reports what the display holds.
        let mut rebooted = boot(&memory, &flash);
        assert!(!rebooted.settings_wanted(&want));
        let hello = rebooted.hello(link::Start::Timer, None).unwrap();
        let Ok(link::Request::Hello(hello)) = link::decode_request(&hello) else {
            panic!("not a hello")
        };
        assert!(hello.features.has(link::Features::SETTINGS));
        assert_eq!(hello.settings, Some(rebooted.settings_state()));
        assert_eq!(hello.address, None);
        // In maintenance on station Wi-Fi the page's address goes along, so the relay can link to it.
        rebooted.address = Some([192, 0, 2, 17]);
        let hello = rebooted.hello(link::Start::Maintenance, None).unwrap();
        let Ok(link::Request::Hello(hello)) = link::decode_request(&hello) else {
            panic!("not a hello")
        };
        assert_eq!(hello.address, Some([192, 0, 2, 17]));
        assert_eq!(page(&mut rebooted, RELAY_TOKEN)["relay_settings"], true);
    }

    #[test]
    fn local_values_win_and_equal_ones_follow_the_relay() {
        let (_, _, mut d) = fresh();
        // Set up before joining: Wi-Fi as the relay will have it, a quieter display and a longer check-in.
        let local = json!({"profiles":[{"ssid":"Site","password":"site-secret"}],"sounds":false,
            "checkin_battery_s":3600,"admin_token":ADMIN});
        assert_eq!(put(&mut d, "", local), 200);
        assert_eq!(page(&mut d, ADMIN)["sources"]["sounds"], "local");
        // Only the token's hash is stored.
        let record = String::from_utf8(d.store.borrow().bytes.clone()).unwrap();
        assert!(!record.contains(ADMIN));
        let welcome = link::encode_response(&LinkResponse::Welcome {
            relay: RELAY,
            status: Status::Enrolled,
            utc_ms: None,
            utc_offset_min: None,
            settings: None,
        })
        .unwrap();
        d.link_answer(&welcome, PEER, true, 1, true).unwrap();
        d.take_relay_settings(&settings_answer(&relay_record()), 2).unwrap();
        // Equal values became inherited; the different ones stay local, and the local token still rules.
        let local = d.settings_state().local;
        assert_eq!(local, Field::CheckinBatteryS.bit() | Field::AdminToken.bit());
        assert_eq!(d.settings().checkin_battery_s, 3600);
        assert_eq!(call(&mut d, "GET", "settings", "", b"", RELAY_TOKEN, false).status, 403);
        // A field set back to the relay's value is inherited again; null inherits too.
        assert_eq!(
            put(&mut d, ADMIN, json!({"checkin_battery_s":1800,"min_redraw_s":60})),
            200
        );
        assert_eq!(
            d.settings_state().local,
            Field::MinRedrawS.bit() | Field::AdminToken.bit()
        );
        assert_eq!(put(&mut d, ADMIN, json!({"min_redraw_s":null})), 200);
        assert_eq!(d.settings_state().local, Field::AdminToken.bit());
        // Typing the relay's token makes the token inherited.
        assert_eq!(put(&mut d, ADMIN, json!({"admin_token":RELAY_TOKEN})), 200);
        assert_eq!(d.settings_state().local, 0);
        assert_eq!(call(&mut d, "GET", "settings", "", b"", RELAY_TOKEN, false).status, 200);
        // Changing one network makes the whole list local; a password left out stays with its network.
        let wifi = json!({"profiles":[{"ssid":"Lab","password":"lab-secret"},{"ssid":"Site"}]});
        assert_eq!(put(&mut d, RELAY_TOKEN, wifi), 200);
        assert_eq!(d.settings().profiles[1].password, "site-secret");
        assert_eq!(d.settings_source(Field::Profiles), Source::Local);
        // Per field, then everything.
        let inherit =
            |d: &mut Test, body: &[u8]| call(d, "POST", "settings/inherit", "", body, RELAY_TOKEN, false).status;
        assert_eq!(put(&mut d, RELAY_TOKEN, json!({"sounds":true})), 200);
        assert_eq!(inherit(&mut d, br#"{"fields":["profiles"]}"#), 200);
        assert_eq!(d.settings_state().local, Field::Sounds.bit());
        assert_eq!(inherit(&mut d, br#"{"fields":["nonsense"]}"#), 400);
        assert_eq!(inherit(&mut d, b""), 200);
        assert_eq!(d.settings_state().local, 0);
        // Out of limits.
        for bad in [
            json!({"checkin_usb_s":5}),
            json!({"hostname":"a..b"}),
            json!({"hostname":".a"}),
            json!({"hostname":"a."}),
            json!({"admin_token":"short"}),
        ] {
            assert_eq!(put(&mut d, RELAY_TOKEN, bad.clone()), 422, "{bad}");
        }
    }

    #[test]
    fn the_relay_can_reset_local_values_and_bad_records_change_nothing() {
        let (_, _, mut d) = joined();
        d.take_relay_settings(&settings_answer(&relay_record()), 2).unwrap();
        assert_eq!(put(&mut d, RELAY_TOKEN, json!({"sounds":true,"refresh_hour":5})), 200);
        let held = d.settings_state();
        // A record out of limits, or one that is not a settings answer, is refused whole.
        let bad = link::encode_response(&LinkResponse::Settings(&[0x05, 0x01, 0x05])).unwrap();
        assert_eq!(d.take_relay_settings(&bad, 3), Err(Error::Settings));
        assert_eq!(
            d.take_relay_settings(&link::encode_response(&LinkResponse::Ack).unwrap(), 3),
            Err(Error::Malformed)
        );
        assert_eq!(d.settings_state(), held);
        let reset = welcome(Status::Known, Some(offer(&d, false, true)));
        assert_eq!(d.link_answer(&reset, PEER, false, 4, true), Ok(Outcome::Known));
        assert_eq!(d.settings_state().local, 0);
        assert!(!d.settings().sounds);
    }

    #[test]
    fn managed_check_in_drops_every_override_and_locks_across_reboots() {
        let (memory, flash, mut d) = joined();
        d.take_relay_settings(&settings_answer(&relay_record()), 2).unwrap();
        assert_eq!(
            put(
                &mut d,
                RELAY_TOKEN,
                json!({"hostname":"fictional-local","sounds":true,"admin_token":ADMIN}),
            ),
            200
        );
        assert_eq!(
            d.settings_state().local,
            Field::Hostname.bit() | Field::Sounds.bit() | Field::AdminToken.bit()
        );
        let managed = welcome(Status::Known, Some(offer(&d, true, false)));
        assert_eq!(d.link_answer(&managed, PEER, false, 3, true), Ok(Outcome::Known));
        assert!(d.settings().admin_token.is_some_and(|t| t.verify(RELAY_TOKEN)));
        assert_eq!(d.settings().hostname, "lobby_sign.example");
        assert!(!d.settings().sounds);
        assert!(d.state.settings == settings::Local::default());
        drop(d);

        let mut d = boot(&memory, &flash);
        assert_eq!(page(&mut d, RELAY_TOKEN)["managed"], true);
        assert_eq!(put(&mut d, RELAY_TOKEN, json!({"sounds":true})), 409);
        let inherit = call(&mut d, "POST", "settings/inherit", "", b"", RELAY_TOKEN, false);
        assert_eq!(inherit.status, 409);
        assert_eq!(inherit.action, Action::None);
        assert!(String::from_utf8_lossy(&inherit.body).contains("relay's administrator"));
        let hello = d.hello(link::Start::Button, None).unwrap();
        let Ok(link::Request::Hello(hello)) = link::decode_request(&hello) else {
            panic!("not a Hello")
        };
        assert_eq!(hello.start, link::Start::Button);
        assert!(hello.features.has(link::Features::SETTINGS));
        assert!(hello.features.has(link::Features::MANAGED));
        assert_eq!(hello.settings.unwrap().local, 0);

        let writes = memory.borrow().writes;
        assert_eq!(d.link_answer(&managed, PEER, false, 4, true), Ok(Outcome::Known));
        assert_eq!(memory.borrow().writes, writes);
        let standalone = welcome(Status::Known, None);
        let wrong_peer = ([0; 6], false);
        assert_eq!(
            d.link_answer(&standalone, wrong_peer, false, 5, true),
            Ok(Outcome::Unexpected)
        );
        assert_eq!(d.link_answer(b"", PEER, false, 6, true), Err(Error::Malformed));
        assert_eq!(page(&mut d, RELAY_TOKEN)["managed"], true);
        assert_eq!(d.link_answer(&standalone, PEER, false, 7, true), Ok(Outcome::Known));
        let mut rebooted = boot(&memory, &flash);
        assert_eq!(page(&mut rebooted, RELAY_TOKEN)["managed"], false);
        assert_eq!(rebooted.settings_state().local, 0);
        assert_eq!(put(&mut rebooted, RELAY_TOKEN, json!({"sounds":true})), 200);
        assert!(rebooted.settings().sounds);
        assert_eq!(rebooted.settings_state().local, Field::Sounds.bit());
    }

    #[test]
    fn managed_policy_commits_atomically_and_waits_for_firmware_confirmation() {
        let (memory, flash, mut d) = joined();
        assert_eq!(put(&mut d, "", json!({"hostname":"fictional-local"})), 200);
        let managed = welcome(Status::Known, Some(offer(&d, true, false)));
        let mask = d.settings_state().local;
        assert_eq!(d.link_answer(&managed, PEER, false, 2, false), Ok(Outcome::Known));
        assert_eq!(d.settings_state().local, mask);
        assert_eq!(page(&mut d, "")["managed"], false);
        memory.borrow_mut().fail = true;
        assert_eq!(d.link_answer(&managed, PEER, false, 3, true), Err(Error::Storage));
        assert_eq!(d.settings_state().local, mask);
        assert_eq!(boot(&memory, &flash).settings_state().local, mask);
        memory.borrow_mut().fail = false;
        assert_eq!(d.link_answer(&managed, PEER, false, 4, true), Ok(Outcome::Known));
        assert_eq!(d.settings_state().local, 0);
        let standalone = welcome(Status::Known, Some(offer(&d, false, false)));
        assert_eq!(d.link_answer(&standalone, PEER, false, 5, true), Ok(Outcome::Known));
        assert_eq!(page(&mut d, "")["managed"], false);
    }

    #[test]
    fn removal_keeps_the_relay_settings() {
        let (memory, flash, mut d) = joined();
        d.take_relay_settings(&settings_answer(&relay_record()), 2).unwrap();
        let managed = welcome(Status::Known, Some(offer(&d, true, false)));
        assert_eq!(d.link_answer(&managed, PEER, false, 3, true), Ok(Outcome::Known));
        let removed = link::encode_response(&LinkResponse::Welcome {
            relay: RELAY,
            status: Status::Removed,
            utc_ms: None,
            utc_offset_min: None,
            settings: None,
        })
        .unwrap();
        assert_eq!(d.link_answer(&removed, PEER, false, 4, true), Ok(Outcome::Removed));
        let mut rebooted = boot(&memory, &flash);
        assert!(rebooted.binding().is_none());
        assert_eq!(page(&mut rebooted, RELAY_TOKEN)["managed"], false);
        // Still on the site's Wi-Fi, behind the same token: it stays reachable for whoever removed it.
        assert_eq!(rebooted.settings().profiles[0].ssid, "Site");
        assert!(rebooted.settings().admin_token.is_some_and(|t| t.verify(RELAY_TOKEN)));
    }

    #[test]
    fn a_record_from_before_relay_settings_keeps_its_values() {
        let (memory, flash, d) = fresh();
        drop(d);
        // Every field, as firmware before relay settings wrote it, with a plain-text token.
        let state = json!({"schema":1,"model":MODEL,"device":ID.to_string(),"firmware":"1.0.6",
            "settings":{"profiles":[{"ssid":"Home","password":"home-secret"}],"hostname":"","admin_token":ADMIN,
                "power_mode":"auto","checkin_battery_s":1800,"checkin_usb_s":30,"checkin_jitter_s":120,
                "min_redraw_s":1800,"maintenance_idle_s":900,"stay_awake":false,"sounds":true},
            "frame":null,"applied":null});
        let text = state.to_string();
        let archive = format!(
            r#"{{"state":{text},"sha256":{}}}"#,
            serde_json::to_string(&crate::digest(text.as_bytes())).unwrap()
        );
        memory.borrow_mut().bytes = archive.into_bytes();
        let mut d = boot(&memory, &flash);
        let s = d.settings();
        assert_eq!((s.checkin_usb_s, s.profiles[0].ssid.as_str()), (30, "Home"));
        // Only the values that differ from the defaults stay local.
        assert_eq!(
            d.settings_state().local,
            Field::Profiles.bit() | Field::AdminToken.bit() | Field::CheckinUsbS.bit()
        );
        assert_eq!(call(&mut d, "GET", "settings", "", b"", ADMIN, false).status, 200);
    }
}

mod firmware_packages {
    use crate::link::{FirmwareChoice, FirmwareError, FirmwareTransfer, firmware_choice};
    use hopaganda_proto::{
        firmware::{BLOCK_BYTES, encode_header},
        link::FirmwareOffer,
    };
    use sha2::{Digest, Sha256};

    fn image(bytes: usize) -> Vec<u8> {
        (0..bytes).map(|i| (i * 7 % 253) as u8).collect()
    }

    fn package(image: &[u8], project: &str, version: &str) -> Vec<u8> {
        let blocks: Vec<Vec<u8>> = image
            .chunks(BLOCK_BYTES as usize)
            .map(|b| miniz_oxide::deflate::compress_to_vec_zlib(b, 6))
            .collect();
        let lengths: Vec<u32> = blocks.iter().map(|b| b.len() as u32).collect();
        let digest: [u8; 32] = Sha256::digest(image).into();
        let mut out = encode_header("E1002", project, version, image.len() as u32, &digest, &lengths).unwrap();
        out.extend(blocks.concat());
        out
    }

    fn offer(package: &[u8]) -> FirmwareOffer<'static> {
        FirmwareOffer {
            version: "0.3.0",
            bytes: package.len() as u32,
            digest: Sha256::digest(package).into(),
            build: None,
            force: false,
        }
    }

    /// Feed the package in link-sized chunks; returns the inflated image or the first error.
    fn receive(package: &[u8], offer: &FirmwareOffer<'_>) -> Result<Vec<u8>, FirmwareError> {
        let mut transfer = FirmwareTransfer::new(offer);
        let mut image = Vec::new();
        while let Some(offset) = transfer.next_offset() {
            let end = package.len().min(offset as usize + 480);
            for block in transfer.push(offset, &package[offset as usize..end])? {
                assert!(block.len() <= BLOCK_BYTES as usize);
                image.extend(block);
            }
        }
        transfer.finish()?;
        Ok(image)
    }

    #[test]
    fn a_package_unpacks_to_its_image_block_by_block() {
        let original = image(150_000);
        let packed = package(&original, "hopaganda-display", "0.3.0");
        assert_eq!(receive(&packed, &offer(&packed)), Ok(original));
    }

    #[test]
    fn damaged_or_foreign_packages_are_refused() {
        let original = image(70_000);
        let packed = package(&original, "hopaganda-display", "0.3.0");
        let right = offer(&packed);
        // A flipped byte in the last block fails inflation or a digest.
        let mut damaged = packed.clone();
        let last = damaged.len() - 3;
        damaged[last] ^= 0x40;
        assert!(receive(&damaged, &right).is_err());
        let foreign = package(&original, "hopaganda-relay", "0.3.0");
        assert_eq!(
            receive(&foreign, &offer(&foreign)),
            Err(FirmwareError::Mismatch("project"))
        );
        let other = package(&original, "hopaganda-display", "0.3.1");
        assert_eq!(receive(&other, &offer(&other)), Err(FirmwareError::Mismatch("version")));
        let mut wrong = right;
        wrong.digest[0] ^= 1;
        assert_eq!(receive(&packed, &wrong), Err(FirmwareError::Digest("package")));
        let mut transfer = FirmwareTransfer::new(&right);
        assert_eq!(transfer.push(5, &packed[5..10]), Err(FirmwareError::Order));
    }

    #[test]
    fn only_newer_versions_are_taken() {
        let plain = |version| FirmwareOffer {
            version,
            bytes: 1,
            digest: [0; 32],
            build: None,
            force: false,
        };
        let choice = |running, version, refused| firmware_choice(running, None, &plain(version), refused);
        assert_eq!(choice("0.2.0", "0.2.1", false), FirmwareChoice::Take);
        assert_eq!(choice("0.2.0", "0.10.0", false), FirmwareChoice::Take);
        assert_eq!(choice("0.2.0", "0.2.0", false), FirmwareChoice::NotNewer);
        assert_eq!(choice("0.2.1", "0.2.0", false), FirmwareChoice::NotNewer);
        assert_eq!(choice("0.2.0", "0.3.0-rc1", false), FirmwareChoice::NotNewer);
        assert_eq!(choice("0.2.0", "0.2.1", true), FirmwareChoice::Refused);
        // Forced offers go by build, whatever the versions.
        let (mine, other) = (Some([1; 32]), Some([2; 32]));
        let forced = |version, build| FirmwareOffer {
            build,
            force: true,
            ..plain(version)
        };
        assert_eq!(
            firmware_choice("0.2.2", mine, &forced("0.2.2", other), false),
            FirmwareChoice::Forced
        );
        assert_eq!(
            firmware_choice("0.2.2", mine, &forced("0.2.0", other), false),
            FirmwareChoice::Forced
        );
        assert_eq!(
            firmware_choice("0.2.2", mine, &forced("0.3.0", other), false),
            FirmwareChoice::Take
        );
        // Never the running build, never a refused package, and no forcing without knowing our own build.
        assert_eq!(
            firmware_choice("0.2.2", mine, &forced("0.2.2", mine), false),
            FirmwareChoice::Running
        );
        assert_eq!(
            firmware_choice("0.2.2", mine, &forced("0.2.2", other), true),
            FirmwareChoice::Refused
        );
        assert_eq!(
            firmware_choice("0.2.2", None, &forced("0.2.2", other), false),
            FirmwareChoice::NotNewer
        );
        // Without force a build only stops a reinstall.
        let unforced = FirmwareOffer {
            force: false,
            ..forced("0.3.0", mine)
        };
        assert_eq!(
            firmware_choice("0.2.2", mine, &unforced, false),
            FirmwareChoice::Running
        );
    }
}
