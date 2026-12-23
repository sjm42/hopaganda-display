// SPDX-License-Identifier: MIT
//! ESP32-S3 services. The main task owns the panel, buttons and sleep. Maintenance adds Wi-Fi and HTTP threads
//! that reach display state only through short, serialized calls.
mod battery;
mod ble;
mod board;
mod charger;
mod epd;
mod http;
mod ota;
mod storage;
mod wifi;

use super::*;
use crate::{
    policy::{Context, Plan, Reason, Screen, Start},
    power::PowerLog,
    status,
};
use board::{Board, Buttons};
use epd::Epd;
use esp_idf_svc::{
    hal::{
        gpio::{PinDriver, Pull},
        peripherals::Peripherals,
        units::FromValueType,
    },
    nvs::EspDefaultNvs,
    ota::{EspOta, SlotState},
};
use esp_idf_sys as sys;
use hopaganda_proto::link::Power;
use serde_json::json;
use std::{
    net::IpAddr,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed},
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use storage::{Nvs, Partition};

const RTC_VALID: u32 = 0x4847_4431;
/// System NVS: the [`PowerLog`], when the power last changed.
const POWER_LOG: &str = "power_log";
/// System NVS: the version and package SHA-256 of a relay-delivered image on trial.
const FW_TRIAL: &str = "fw_trial";
/// System NVS: the SHA-256 of a package whose image failed its trial, never taken again.
const FW_REFUSED: &str = "fw_refused";
/// System NVS: the relay's UTC offset in minutes from the last check-in that carried one.
const UTC_OFFSET: &str = "utc_offset";
/// System NVS: when the content now on the panel first appeared there, as `<fingerprint, 16 hex digits> <UTC seconds>
/// <offset minutes>`. Kept beside the display record, which older firmware must still read after a rollback.
const CONTENT_AT: &str = "content_at";

fn nvs_text(nvs: &EspDefaultNvs, key: &str) -> Option<String> {
    let mut buffer = [0u8; 128];
    nvs.get_str(key, &mut buffer).ok().flatten().map(str::to_string)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
// Retained across deep sleep, reinitialized at power-up.
#[unsafe(link_section = ".rtc.data")]
static RTC_MAGIC: AtomicU32 = AtomicU32::new(0);
#[unsafe(link_section = ".rtc.data")]
static RTC_LAST_REFRESH: AtomicU32 = AtomicU32::new(0);
#[unsafe(link_section = ".rtc.data")]
static RTC_WAKES: AtomicU32 = AtomicU32::new(0);
#[unsafe(link_section = ".rtc.data")]
static RTC_LOCAL_SCREEN: AtomicBool = AtomicBool::new(false);
/// The last relay link result, as `LINK_TEXT` index. Zero: none since power-up.
#[unsafe(link_section = ".rtc.data")]
static RTC_LINK: AtomicU32 = AtomicU32::new(0);
#[unsafe(link_section = ".rtc.data")]
static RTC_LINK_AT: AtomicU32 = AtomicU32::new(0);
/// The relay's signal strength on the last opened link, in dBm. `NO_SIGNAL` when unknown.
#[unsafe(link_section = ".rtc.data")]
static RTC_LINK_RSSI: AtomicI32 = AtomicI32::new(NO_SIGNAL);
const NO_SIGNAL: i32 = i32::MIN;
/// Check-ins in a row that did not reach the relay.
#[unsafe(link_section = ".rtc.data")]
static RTC_LINK_MISSES: AtomicU32 = AtomicU32::new(0);
/// Paired, but no frame from the relay yet: check in early until one arrives. See [`policy::next_follow_up`].
#[unsafe(link_section = ".rtc.data")]
static RTC_AWAITING_CONTENT: AtomicBool = AtomicBool::new(false);
/// The last early check-in interval in seconds, 0 before the first.
#[unsafe(link_section = ".rtc.data")]
static RTC_FOLLOW_UP_S: AtomicU32 = AtomicU32::new(0);
/// The relay's clock minus ours at the last check-in, in milliseconds. `NO_OFFSET` when unknown.
#[unsafe(link_section = ".rtc.data")]
static RTC_RELAY_OFFSET_MS: AtomicI32 = AtomicI32::new(NO_OFFSET);
const NO_OFFSET: i32 = i32::MIN;
/// The relay's UTC offset in minutes, loaded from system NVS at boot. `NO_UTC_OFFSET` until a relay has sent one.
static UTC_OFFSET_MIN: AtomicI32 = AtomicI32::new(NO_UTC_OFFSET);
const NO_UTC_OFFSET: i32 = i32::MIN;

/// Local time now: the calendar clock with the relay's offset, UTC until a relay has sent one.
fn now_local() -> Option<status::Moment> {
    let offset = UTC_OFFSET_MIN.load(Relaxed);
    utc().map(|utc| status::Moment {
        utc,
        offset_min: i16::try_from(offset).unwrap_or(0),
    })
}

/// NTP set the clock in this boot. The relay's time is then only compared, never taken.
static NTP_SYNCED: AtomicBool = AtomicBool::new(false);
/// The offset was measured against an NTP-set clock.
static OFFSET_VS_NTP: AtomicBool = AtomicBool::new(false);
/// System clock and monotonic milliseconds when our code last saw the clock set. SNTP steps the clock on its own
/// thread; comparing against this base measures the step.
static CLOCK_BASE: Mutex<(u64, u64)> = Mutex::new((0, 0));

/// ", relay -62 dBm" for console lines, or nothing.
fn signal_text() -> String {
    last_signal()
        .map(|dbm| format!(", relay {dbm} dBm"))
        .unwrap_or_default()
}

fn remember_signal(dbm: Option<i8>) {
    RTC_LINK_RSSI.store(dbm.map_or(NO_SIGNAL, i32::from), Relaxed);
}

fn last_signal() -> Option<i32> {
    Some(RTC_LINK_RSSI.load(Relaxed)).filter(|&dbm| dbm != NO_SIGNAL)
}

const LINK_TEXT: [&str; 12] = [
    "none yet",
    "ok",
    "removed by relay",
    "relay does not know this display",
    "relay refused",
    "unexpected answer",
    "relay not found",
    "connection failed",
    "pairing or encryption failed",
    "exchange failed",
    "ok, new content received",
    "content transfer failed",
];

fn remember_link(index: u32) {
    RTC_LINK.store(index, Relaxed);
    RTC_LINK_AT.store(clock(), Relaxed);
    RTC_MAGIC.store(RTC_VALID, Relaxed);
}

#[derive(Default)]
struct Status {
    setup_ap: AtomicBool,
    connected: AtomicBool,
    network_ready: AtomicBool,
    network_failed: AtomicBool,
    stop: AtomicBool,
    http_listening: AtomicBool,
    pending: AtomicBool,
    panel_busy: AtomicBool,
    ota: AtomicI32,
    rssi: AtomicI32,
    stack: AtomicU32,
    refresh_ms: AtomicU32,
    refresh_error: Mutex<Option<&'static str>>,
    address: Mutex<Option<IpAddr>>,
    ssid: Mutex<String>,
    ap: OnceLock<(String, String)>,
}

struct Device {
    display: Mutex<Display<Nvs, Partition>>,
    id: String,
    restricted: bool,
    slot: String,
    built: String,
    flash_size: u32,
    reset_reason: u32,
    wake: &'static str,
    status: Status,
    actions: SyncSender<Action>,
    last_activity: AtomicU32,
}

fn millis() -> u64 {
    unsafe { sys::esp_timer_get_time() as u64 / 1000 }
}
fn seconds() -> u64 {
    millis() / 1000
}
fn wait(ms: u64) {
    thread::sleep(Duration::from_millis(ms));
}
/// System clock in milliseconds since the Unix epoch; near zero until something sets it.
fn clock_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
/// Calendar time, once NTP or a relay check-in has set the clock.
fn utc() -> Option<u64> {
    let ms = clock_ms();
    (ms >= link::CALENDAR_MS).then_some(ms / 1000)
}

/// Remember the clock as it is now, as the base for measuring the next SNTP step.
fn rebase_clock() {
    if let Ok(mut base) = CLOCK_BASE.lock() {
        *base = (clock_ms(), millis());
    }
}

/// Move the RTC timestamps by a clock step, so their ages stay right.
fn shift_stamps(step_ms: i64) {
    let shift = (step_ms as f64 / 1000.0).round() as i64;
    for stamp in [&RTC_LINK_AT, &RTC_LAST_REFRESH] {
        let at = stamp.load(Relaxed);
        if at != 0 {
            stamp.store((i64::from(at) + shift).clamp(1, i64::from(u32::MAX)) as u32, Relaxed);
        }
    }
}

/// SNTP has set the clock: measure the step against the base, move the timestamps and say what happened.
fn ntp_set_clock() {
    let (now, mono) = (clock_ms(), millis());
    let Ok(mut base) = CLOCK_BASE.lock() else {
        return;
    };
    let before = base.0 + mono.saturating_sub(base.1);
    *base = (now, mono);
    drop(base);
    let step_ms = now as i64 - before as i64;
    shift_stamps(step_ms);
    NTP_SYNCED.store(true, Relaxed);
    if before < link::CALENDAR_MS {
        println!("Clock: set by NTP to {}", link::utc_text(now / 1000));
    } else if step_ms.abs() >= 1000 {
        println!("Clock: corrected by {:+.1} s from NTP", step_ms as f64 / 1000.0);
    }
}

/// Take the bound relay's time from its accepted `Welcome` when this clock is unset or has drifted. The RTC timestamps
/// move by the same step, so their ages stay right.
fn adopt_relay_time(answer: &[u8]) {
    let now_ms = clock_ms();
    let ntp = NTP_SYNCED.load(Relaxed);
    if let Some(offset) = link::relay_offset(answer, now_ms) {
        RTC_RELAY_OFFSET_MS.store(
            offset.clamp(i64::from(NO_OFFSET) + 1, i64::from(i32::MAX)) as i32,
            Relaxed,
        );
        OFFSET_VS_NTP.store(ntp, Relaxed);
        if ntp && offset.abs() >= link::CLOCK_TOLERANCE_MS {
            println!(
                "Clock: relay runs {:+.1} s from NTP time; keeping NTP",
                offset as f64 / 1000.0
            );
        }
    }
    if ntp {
        return;
    }
    let Some((relay_ms, step_ms)) = link::clock_correction(answer, now_ms) else {
        return;
    };
    let time = sys::timeval {
        tv_sec: (relay_ms / 1000) as _,
        tv_usec: (relay_ms % 1000 * 1000) as _,
    };
    if unsafe { sys::settimeofday(&time, std::ptr::null()) } != 0 {
        eprintln!("Clock: could not set the relay's time");
        return;
    }
    rebase_clock();
    shift_stamps(step_ms);
    if now_ms < link::CALENDAR_MS {
        println!("Clock: set from relay to {}", link::utc_text(relay_ms / 1000));
    } else {
        println!("Clock: corrected by {:+.1} s from relay", step_ms as f64 / 1000.0);
    }
}

/// Seconds on the system clock, which ESP-IDF keeps running through deep sleep. Calendar time once NTP or a relay
/// set it.
fn clock() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32)
}
fn feed_watchdog() {
    unsafe { sys::esp_task_wdt_reset() };
}
fn idf_version() -> String {
    format!("v{}.{}", sys::ESP_IDF_VERSION_MAJOR, sys::ESP_IDF_VERSION_MINOR)
}

impl Device {
    fn with<T>(&self, f: impl FnOnce(&mut Display<Nvs, Partition>) -> T) -> T {
        f(&mut self.display.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn ip(&self) -> Option<IpAddr> {
        self.status.address.lock().ok().and_then(|v| *v)
    }

    fn print_setup(&self) {
        if let Some((name, password)) = self.status.ap.get() {
            println!("Maintenance setup network: {name} {password} http://10.42.42.1/");
        }
    }

    fn metrics(&self) -> serde_json::Value {
        let s = &self.status;
        let (stay, idle, battery, power) = self.with(|r| {
            (
                r.settings().stay_awake,
                r.settings().maintenance_idle_s,
                r.battery_mv,
                r.power,
            )
        });
        let quiet = (seconds() as u32).saturating_sub(self.last_activity.load(Relaxed));
        json!({
            "restricted":self.restricted as u8, "idf":idf_version(), "board":MODEL, "slot":self.slot,
            "reset":self.reset_reason, "wake":self.wake, "wakes":RTC_WAKES.load(Relaxed),
            "flash_bytes":self.flash_size, "psram_bytes":unsafe{sys::esp_psram_get_size()},
            "internal_free":unsafe{sys::heap_caps_get_free_size(sys::MALLOC_CAP_INTERNAL)},
            "heap_min":unsafe{sys::esp_get_minimum_free_heap_size()}, "stack_min":s.stack.load(Relaxed),
            "ip":self.ip().map(|ip| ip.to_string()), "rssi_dbm":s.rssi.load(Relaxed),
            "wifi":s.connected.load(Relaxed) as u8, "setup_ap":s.setup_ap.load(Relaxed) as u8,
            "ota":s.ota.load(Relaxed), "panel_busy":s.panel_busy.load(Relaxed) as u8,
            "refresh_ms":s.refresh_ms.load(Relaxed),
            "refresh_error":s.refresh_error.lock().ok().and_then(|e| *e),
            "battery_mv":battery, "battery_pct":battery.map(status::battery_percent),
            "power":power.map(status::power_name), "commit":env!("DISPLAY_COMMIT"), "build":self.built,
            "pending":s.pending.load(Relaxed) as u8, "stay_awake":stay as u8, "idle_left_s":idle.saturating_sub(quiet),
            "link":LINK_TEXT.get(RTC_LINK.load(Relaxed) as usize).copied(),
            "link_ago_s":(RTC_LINK.load(Relaxed) != 0).then(|| clock().saturating_sub(RTC_LINK_AT.load(Relaxed))),
            "link_rssi_dbm":last_signal(), "utc":utc(),
            "relay_clock_ms":Some(RTC_RELAY_OFFSET_MS.load(Relaxed)).filter(|&ms| ms != NO_OFFSET),
            "relay_clock_vs":if OFFSET_VS_NTP.load(Relaxed) { "NTP" } else { "local clock" }
        })
    }

    fn schedule(self: &Arc<Self>, action: Action) -> bool {
        match action {
            Action::None => true,
            Action::Ota(url) => ota::start(self.clone(), url),
            job => self.actions.try_send(job).is_ok(),
        }
    }
}

fn classify(reason: sys::esp_reset_reason_t, cause: sys::esp_sleep_source_t) -> (Start, &'static str) {
    match reason {
        sys::esp_reset_reason_t_ESP_RST_DEEPSLEEP => match cause {
            sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_TIMER => (Start::Timer, "timer"),
            sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_EXT1 => (Start::Button, "button"),
            _ => (Start::Timer, "deep-sleep"),
        },
        sys::esp_reset_reason_t_ESP_RST_POWERON => (Start::PowerOn, "power-on"),
        sys::esp_reset_reason_t_ESP_RST_PANIC => (Start::Abnormal, "panic"),
        sys::esp_reset_reason_t_ESP_RST_INT_WDT
        | sys::esp_reset_reason_t_ESP_RST_TASK_WDT
        | sys::esp_reset_reason_t_ESP_RST_WDT => (Start::Abnormal, "watchdog"),
        sys::esp_reset_reason_t_ESP_RST_BROWNOUT | sys::esp_reset_reason_t_ESP_RST_PWR_GLITCH => {
            (Start::Abnormal, "brownout")
        }
        sys::esp_reset_reason_t_ESP_RST_SW => (Start::Reset, "software"),
        sys::esp_reset_reason_t_ESP_RST_USB | sys::esp_reset_reason_t_ESP_RST_JTAG => (Start::Reset, "usb"),
        sys::esp_reset_reason_t_ESP_RST_EXT => (Start::Reset, "external"),
        _ => (Start::Reset, "unknown"),
    }
}

/// How often maintenance reads the charger again, so the page and the next check-in follow USB being plugged in.
const POWER_POLL_S: u64 = 5;
/// The same while waiting awake on external power, where the display goes to sleep soon after USB is unplugged.
const WAIT_POWER_POLL_MS: u64 = 1000;

struct Controller {
    device: Arc<Device>,
    board: Board,
    epd: Option<Epd>,
    charger: charger::Charger,
    battery: battery::Battery,
    maintenance: Option<EspDefaultNvs>,
    modem: Option<esp_idf_svc::hal::modem::Modem<'static>>,
    actions: Receiver<Action>,
    power_log: PowerLog,
    /// The last charger reading, `None` when it did not answer. [`Device`] keeps the last known state instead.
    charger_read: Option<Power>,
    abnormal_streak: u8,
    start: Start,
    /// A check-in in this wake delivered a frame and refreshed the panel with it.
    delivered: bool,
    /// Maintenance is running: check-ins say so in `Hello`.
    maintaining: bool,
    /// Something the relay should hear about changed since the last check-in, such as the content on the panel.
    /// Reported at once with another check-in: reconnecting costs little before sleep.
    report_due: bool,
    /// The relay asked this display to enter maintenance after this check-in.
    enter_maintenance: bool,
}

pub fn run() -> anyhow::Result<()> {
    let p = Peripherals::take()?;
    let mut mac = [0; 6];
    let mut flash_size = 0;
    sys::esp!(unsafe { sys::esp_efuse_mac_get_default(mac.as_mut_ptr()) })?;
    sys::esp!(unsafe { sys::esp_flash_get_size(std::ptr::null_mut(), &mut flash_size) })?;
    let id = DeviceId(mac);
    let ota = EspOta::new()?;
    let slot = ota.get_running_slot()?;
    let unverified = slot.state == SlotState::Unverified;
    // The ELF SHA-256 from the application descriptor: every build has its own.
    let build: Option<[u8; 32]> = slot
        .firmware
        .as_ref()
        .and_then(|f| f.signature.as_ref())
        .and_then(|s| s.as_slice().try_into().ok())
        .filter(|b| *b != [0; 32]);
    drop(ota);
    let reset_reason = unsafe { sys::esp_reset_reason() };
    let (start, wake) = classify(reset_reason, unsafe { sys::esp_sleep_get_wakeup_cause() });
    let ext1 = if start == Start::Button {
        unsafe { sys::esp_sleep_get_ext1_wakeup_status() }
    } else {
        0
    };
    RTC_WAKES.fetch_add(1, Relaxed);
    println!(
        "Hopaganda display {VERSION} build {} IDF {} flash {flash_size} PSRAM {} slot {} start {wake}",
        build.as_ref().map_or("unknown".into(), crate::short_build),
        idf_version(),
        unsafe { sys::esp_psram_get_size() },
        slot.label
    );

    let mut maintenance = storage::maintenance().ok();
    if let Some(minutes) = maintenance.as_ref().and_then(|n| n.get_i16(UTC_OFFSET).ok().flatten()) {
        UTC_OFFSET_MIN.store(minutes.into(), Relaxed);
    }
    // An image from the relay confirms itself by reaching the relay, not through maintenance.
    let trial = maintenance.as_ref().and_then(|n| nvs_text(n, FW_TRIAL));
    let ble_trial = unverified && trial.is_some();
    if unverified && !ble_trial {
        println!("Firmware image on trial: confirming in 8 s if healthy, else rolling back");
    }
    if !unverified && let (Some(trial), Some(nvs)) = (&trial, &maintenance) {
        // The trial ended before this firmware could decide: the bootloader rolled back after a crash.
        if let Some((version, digest)) = trial.split_once(' ')
            && version != VERSION
        {
            warnln!("Firmware: the update to {version} was rolled back; it is not taken again");
            let _ = nvs.set_str(FW_REFUSED, digest);
        }
        let _ = nvs.remove(FW_TRIAL);
    }
    let mut abnormal_streak = maintenance
        .as_ref()
        .and_then(|n| n.get_u8("abnormal").ok().flatten())
        .unwrap_or(0);
    if start == Start::Abnormal {
        abnormal_streak = abnormal_streak.saturating_add(1);
        if let Some(nvs) = &maintenance {
            let _ = nvs.set_u8("abnormal", abnormal_streak);
        }
    }
    let loaded = maintenance
        .as_mut()
        .ok_or(Error::Storage)
        .and_then(|nvs| storage::load(id, nvs));
    let restricted = loaded.is_err();
    if let Err(error) = &loaded {
        eprintln!("Display record unavailable ({error:?}); running with defaults");
    }
    let mut display = loaded
        .or_else(|_| storage::restricted(id))
        .map_err(|e| anyhow::anyhow!("Storage: {e:?}"))?;
    display.build = build;
    // Before the radio or the panel load the battery.
    let mut battery = battery::Battery {
        adc: p.adc1,
        pin: p.pins.gpio1,
        enable: p.pins.gpio21,
    };
    display.battery_mv = battery.read();
    let mut charger = charger::Charger::new(p.i2c0, p.pins.gpio39, p.pins.gpio40);
    let charger_read = charger.read();
    display.power = charger_read;
    match display.battery_mv {
        Some(mv) => println!(
            "Battery: {mv} mV, {} %, {}",
            status::battery_percent(mv),
            status::power_text(display.power)
        ),
        None => println!("Battery: not measured, {}", status::power_text(display.power)),
    }
    let sounds = display.settings().sounds;

    let mut board = Board::new(board::Pins {
        green: p.pins.gpio3,
        middle: p.pins.gpio4,
        left: p.pins.gpio5,
        led: p.pins.gpio6,
        buzzer: p.pins.gpio45,
        timer: p.ledc.timer0,
        channel: p.ledc.channel0,
    })?;
    board.sounds = sounds;
    let mut epd = Epd::new(epd::Pins {
        spi: p.spi2,
        sclk: p.pins.gpio7,
        mosi: p.pins.gpio9,
        cs: p.pins.gpio10,
        dc: p.pins.gpio11,
        reset: p.pins.gpio12,
        busy: p.pins.gpio13,
        sd_cs: p.pins.gpio14,
    })
    .map_err(|error| eprintln!("Panel unavailable: {error}"))
    .ok();
    if let Some(epd) = &mut epd {
        epd.known = storage::panel_known(maintenance.as_ref());
        // Earlier firmware has drawn content on this panel, which only works on an E1002.
        if !epd.known && display.applied_state().is_some() {
            epd.known = true;
            storage::set_panel_known(maintenance.as_ref());
        }
    }

    let (actions, rx) = sync_channel(4);
    let device = Arc::new(Device {
        display: Mutex::new(display),
        id: id.to_string(),
        restricted,
        slot: slot.label.to_string(),
        built: slot
            .firmware
            .as_ref()
            .map_or_else(String::new, |info| info.released.to_string()),
        flash_size,
        reset_reason,
        wake,
        status: Status::default(),
        actions,
        last_activity: AtomicU32::new(seconds() as u32),
    });
    device.status.pending.store(unverified, Relaxed);
    let watching = unsafe { sys::esp_task_wdt_add(std::ptr::null_mut()) } == sys::ESP_OK;
    if !watching {
        eprintln!("Main task watchdog unavailable");
    }

    let woke = Buttons {
        green: ext1 & (1 << board::GREEN) != 0,
        middle: ext1 & (1 << board::MIDDLE) != 0,
        left: ext1 & (1 << board::LEFT) != 0,
    };
    let measured = millis();
    let held = if woke.any() || board.buttons().any() {
        board.measure(woke, measured as u32)
    } else {
        Default::default()
    };
    let gesture = policy::gesture(held);
    let (plan, check_in) = choose(&device, start, gesture, abnormal_streak, unverified, ble_trial);
    println!(
        "Gesture {gesture:?} ({held:?}, sampled from {measured} ms), since refresh {:?} s, plan {plan:?}, \
         check-in {check_in}",
        since_refresh()
    );
    let power_log = maintenance
        .as_ref()
        .and_then(|nvs| nvs_text(nvs, POWER_LOG))
        .map(|text| PowerLog::parse(&text))
        .unwrap_or_default();

    let mut controller = Controller {
        device,
        board,
        epd,
        charger,
        battery,
        maintenance,
        modem: Some(p.modem),
        actions: rx,
        power_log,
        charger_read,
        abnormal_streak,
        start,
        delivered: false,
        maintaining: false,
        report_due: false,
        enter_maintenance: false,
    };
    // A second reading, before a change since the last wake counts.
    controller.refresh_power();
    if let Some(trial) = trial.filter(|_| ble_trial) {
        controller.confirm_trial(&trial);
    }
    let mut plan = controller.visited(plan, check_in && !ble_trial);
    let mut announce = gesture == policy::Gesture::Maintenance;
    loop {
        controller.execute(plan, announce)?;
        (plan, announce) = controller.rest();
    }
}

/// Seconds since the last panel refresh, when known across sleep.
fn since_refresh() -> Option<u64> {
    let at = RTC_LAST_REFRESH.load(Relaxed);
    (RTC_MAGIC.load(Relaxed) == RTC_VALID && at != 0).then(|| u64::from(clock().saturating_sub(at)))
}

/// What to do after a start or wake, and whether to check in first.
fn choose(
    device: &Device,
    start: Start,
    gesture: policy::Gesture,
    abnormal_streak: u8,
    unverified_image: bool,
    relay_trial: bool,
) -> (Plan, bool) {
    let since_refresh = since_refresh();
    device.with(|d| {
        let ctx = Context {
            start,
            gesture,
            since_refresh_s: since_refresh,
            clock: now_local().map(|now| policy::Clock {
                now,
                last_refresh: since_refresh.map(|_| u64::from(RTC_LAST_REFRESH.load(Relaxed))),
            }),
            abnormal_streak,
            unverified_image,
            relay_trial,
            bound: d.binding().is_some(),
            low_battery: policy::low_battery(d.battery_mv, d.power),
            settings: &d.settings(),
        };
        let plan = policy::plan(&ctx);
        (plan, policy::checks_in(&ctx, plan))
    })
}

impl Controller {
    /// Check in if asked to, and return what is left of the plan after it.
    fn visited(&mut self, mut plan: Plan, check_in: bool) -> Plan {
        self.delivered = false;
        if check_in && self.check_in() == Some(link::Outcome::Removed) && plan == Plan::Sleep {
            // The relay let this display go: replace its content with the unpaired identification.
            plan = Plan::Show(Screen::Best, Reason::Manual);
        }
        if self.delivered && matches!(plan, Plan::Show(Screen::Best, _)) {
            // The delivered frame is the best image and is already on the panel.
            plan = Plan::Sleep;
        }
        if std::mem::take(&mut self.enter_maintenance) {
            // Asked by the relay at this check-in. The panel keeps its content: nobody need be there to read an access
            // screen, and the relay's display list links to the page.
            plan = match plan {
                Plan::Sleep => Plan::Maintenance(None),
                Plan::Show(Screen::Best, reason) => Plan::Maintenance(Some(reason)),
                other => other,
            };
        }
        plan
    }

    fn execute(&mut self, plan: Plan, announce: bool) -> anyhow::Result<()> {
        match plan {
            Plan::Show(screen, reason) => self.show(screen, reason),
            Plan::CheckIn => {
                self.execute_link_press();
                if std::mem::take(&mut self.enter_maintenance) {
                    // Green answered by a maintenance request: someone stands at the display, so show the access
                    // screen.
                    return self.execute(Plan::Maintenance(None), true);
                }
            }
            Plan::Enroll => self.enroll(),
            Plan::ConfirmReset => {
                println!("Factory reset: press green within 8 s to confirm");
                if self.board.wait_green(8000) {
                    self.board.signal(3);
                    let done = self
                        .maintenance
                        .as_mut()
                        .ok_or(Error::Storage)
                        .and_then(storage::factory_reset);
                    println!("Factory reset {}", if done.is_ok() { "complete" } else { "failed" });
                    RTC_MAGIC.store(0, Relaxed);
                    // The restart redraws the identification screen over the old pixels.
                    esp_idf_svc::hal::reset::restart();
                }
                self.board.signal(1);
            }
            Plan::Maintenance(startup) => {
                if let Some(reason) = startup {
                    self.show(Screen::Best, reason);
                }
                if self.maintenance(announce)? {
                    // Green in maintenance: pair an unpaired display, or check in with the relay.
                    if self.device.with(|d| d.binding().is_some()) {
                        self.execute_link_press();
                    } else {
                        self.enroll();
                    }
                }
            }
            Plan::Sleep => {}
        }
        self.report();
        Ok(())
    }

    /// Wait for the next thing to do. On external power the display waits awake and this returns the next plan and
    /// whether to show the access screen. Otherwise it goes to deep sleep, which ends in a new start.
    fn rest(&mut self) -> (Plan, bool) {
        loop {
            self.refresh_power();
            self.report();
            if std::mem::take(&mut self.enter_maintenance) {
                return (Plan::Maintenance(None), false);
            }
            let (settings, power) = self.device.with(|d| (d.settings(), d.power));
            let external = power.is_some_and(Power::external);
            let mut pause = policy::sleep_seconds(
                &settings,
                external,
                now_local(),
                since_refresh(),
                self.abnormal_streak,
                unsafe { sys::esp_random() },
            );
            if let Some(early) = self.follow_up(settings.checkin_s(external)) {
                warnln!("Check-in: no content from the relay yet; trying again in {early} s");
                pause = pause.min(u64::from(early));
            }
            if self.abnormal_streak > 0 && self.start != Start::Abnormal {
                // A cycle that began normally and got here ends the abnormal streak.
                self.abnormal_streak = 0;
                if let Some(nvs) = &self.maintenance {
                    let _ = nvs.remove("abnormal");
                }
            }
            if !policy::waits_awake(self.charger_read, self.abnormal_streak) {
                self.sleep(pause);
            }
            if self.modem.is_none() {
                // Maintenance has used the Wi-Fi driver, which starts once per boot.
                println!("Starting afresh after maintenance");
                self.sleep(1);
            }
            let Some(gesture) = self.wait_awake(pause) else {
                // USB was unplugged, or the charger does not answer.
                continue;
            };
            self.start = if gesture == policy::Gesture::None {
                Start::Timer
            } else {
                Start::Button
            };
            let (plan, check_in) = choose(&self.device, self.start, gesture, self.abnormal_streak, false, false);
            if matches!(plan, Plan::Show(_, Reason::Daily)) {
                // The new start draws the daily refresh and clears whatever memory has piled up since the last one.
                println!("Daily refresh is due: starting afresh");
                self.sleep(1);
            }
            println!("Gesture {gesture:?}, plan {plan:?}, check-in {check_in}");
            return (self.visited(plan, check_in), gesture == policy::Gesture::Maintenance);
        }
    }

    /// Wait on external power with the radio idle, for `pause` seconds or until a button is used. `None` when external
    /// power is gone.
    fn wait_awake(&mut self, pause: u64) -> Option<policy::Gesture> {
        let free = |kind| unsafe { sys::heap_caps_get_free_size(kind) } / 1024;
        println!(
            "On external power: awake, next check-in in {pause} s; memory free: {} kB internal, {} kB PSRAM",
            free(sys::MALLOC_CAP_INTERNAL),
            free(sys::MALLOC_CAP_SPIRAM)
        );
        let deadline = millis() + pause * 1000;
        let mut next_power = millis() + WAIT_POWER_POLL_MS;
        // A button still held from before is not a new press.
        let mut released = false;
        while millis() < deadline {
            feed_watchdog();
            let pressed = self.board.buttons();
            if released && pressed.any() {
                let gesture = policy::gesture(self.board.measure(pressed, 0));
                if gesture != policy::Gesture::None {
                    self.measure_battery();
                    return Some(gesture);
                }
                released = false;
            }
            released |= !pressed.any();
            if millis() >= next_power {
                next_power = millis() + WAIT_POWER_POLL_MS;
                self.refresh_power();
                if !policy::waits_awake(self.charger_read, self.abnormal_streak) {
                    self.measure_battery();
                    return None;
                }
                self.report();
                if self.enter_maintenance {
                    return None;
                }
            }
            wait(20);
        }
        self.measure_battery();
        Some(policy::Gesture::None)
    }

    /// Build the frame for a screen. Returns it with the stored fingerprint when it is the stored content.
    fn frame(&mut self, screen: Screen) -> Option<(hopaganda_render::Frame, Option<[u8; 32]>)> {
        let d = &self.device;
        let result = match screen {
            Screen::Best => match d.with(|d| d.content(seconds())) {
                Ok(Some(frame)) => {
                    let fingerprint = frame.fingerprint();
                    Ok((frame, Some(fingerprint)))
                }
                Ok(None) => {
                    let relay = d.with(|d| d.binding().map(|b| b.relay.clone()));
                    let (paired, hint) = match relay {
                        Some(relay) => (format!("Paired with relay {relay}"), "Waiting for content".into()),
                        None => ("Not paired with a relay".into(), "Press GREEN to pair".into()),
                    };
                    screens::text_screen(
                        "HOPAGANDA",
                        &[
                            format!("Display {}", d.id),
                            paired,
                            hint,
                            format!("Firmware {VERSION}"),
                            "Hold LEFT + MIDDLE 3 s".into(),
                            "for maintenance".into(),
                        ],
                    )
                    .map(|f| (f, None))
                }
                Err(_) => screens::text_screen(
                    "IMAGE INVALID",
                    &[
                        format!("Display {}", d.id),
                        "The stored image failed".into(),
                        "verification. Send a".into(),
                        "complete image again.".into(),
                    ],
                )
                .map(|f| (f, None)),
            },
            Screen::Diagnostics => {
                let s = &d.status;
                let extra = vec![
                    format!("Start {} wake #{}", d.wake, RTC_WAKES.load(Relaxed)),
                    format!("Uptime {} s, slot {}", seconds(), d.slot),
                    format!("Last refresh {} ms", s.refresh_ms.load(Relaxed)),
                    match d.ip() {
                        Some(ip) => format!("IP {ip}"),
                        None => "Wi-Fi off".into(),
                    },
                    match d.with(|r| (r.battery_mv, r.power)) {
                        (Some(mv), power) => {
                            format!(
                                "Battery {mv} mV, {} %, {}",
                                status::battery_percent(mv),
                                status::power_text(power)
                            )
                        }
                        (None, power) => format!("Battery: not measured, {}", status::power_text(power)),
                    },
                    utc().map_or_else(|| "Time: not set".into(), |now| format!("Time {}", link::utc_text(now))),
                    match RTC_LINK.load(Relaxed) {
                        0 => "Link: none since power-up".into(),
                        index => format!(
                            "Link: {} {} s ago{}",
                            LINK_TEXT.get(index as usize).unwrap_or(&"?"),
                            clock().saturating_sub(RTC_LINK_AT.load(Relaxed)),
                            last_signal().map(|dbm| format!(", {dbm} dBm")).unwrap_or_default()
                        ),
                    },
                ];
                d.with(|r| screens::text_screen("DIAGNOSTICS", &r.diagnostics(&extra)))
                    .map(|f| (self.with_service_status(f), None))
            }
            Screen::TestPattern => screens::test_pattern().map(|f| (f, None)),
        };
        result.map_err(|e| eprintln!("Cannot build {screen:?}: {e:?}")).ok()
    }

    /// A green press on a paired display: check in and signal the result.
    fn execute_link_press(&mut self) {
        match self.check_in() {
            Some(link::Outcome::Known) => self.board.signal(1),
            Some(link::Outcome::Removed) => {
                self.board.signal(3);
                self.show(Screen::Best, Reason::Manual);
            }
            _ => self.board.signal(2),
        }
    }

    /// Read the charger again: USB may have come or gone since the wake began. A change is logged; a failed read keeps
    /// the last state.
    fn refresh_power(&mut self) {
        let external = self.device.with(|d| d.power.map(Power::external));
        let mut read = self.charger.read();
        if read.is_none() || read.map(Power::external) != external {
            // Look twice before the display changes its ways.
            wait(100);
            read = self.charger.read();
        }
        self.charger_read = read;
        let Some(power) = read else {
            return;
        };
        let before = self.device.with(|d| d.power.replace(power));
        if before != Some(power) {
            println!("Charger: {}", status::power_text(Some(power)));
            self.device.with(|d| d.event(seconds(), "Power source changed"));
        }
        self.note_power();
    }

    /// Remember when the power changed, for the relay to hear at once.
    fn note_power(&mut self) {
        let Some(power) = self.charger_read else {
            return;
        };
        if self.power_log.note(power, utc()) {
            self.report_due = true;
            if let Some(nvs) = &self.maintenance
                && nvs.set_str(POWER_LOG, &self.power_log.text()).is_err()
            {
                eprintln!("Charger: time of the change not saved");
            }
        }
    }

    /// Read the battery for the next report. A failed reading keeps the last one.
    fn measure_battery(&mut self) {
        if let Some(mv) = self.battery.read() {
            self.device.with(|d| d.battery_mv = Some(mv));
        }
    }

    /// Read the battery again during maintenance, on battery power only. The radio draws current, so the reading is a
    /// little low; it decides only whether a display without a relay stays awake.
    fn refresh_battery(&mut self) {
        if self.device.with(|d| d.power.is_some_and(Power::external)) {
            return;
        }
        if let Some(mv) = self.battery.read() {
            let crossed = self.device.with(|d| {
                let before = policy::low_battery(d.battery_mv, d.power);
                d.battery_mv = Some(mv);
                !before && policy::low_battery(d.battery_mv, d.power)
            });
            if crossed {
                warnln!("Battery: {mv} mV is low");
                self.device.with(|d| d.event(seconds(), "Battery low"));
            }
        }
    }

    /// Check in with the bound relay, then report back at once what the visit changed, such as a delivered frame
    /// now on the panel: another visit right after it, up to two. Returns the last answer, or `None` when none came.
    fn check_in(&mut self) -> Option<link::Outcome> {
        self.report_due = false;
        let mut outcome = self.visit()?;
        for _ in 0..2 {
            if outcome != link::Outcome::Known || !std::mem::take(&mut self.report_due) {
                break;
            }
            println!("Check-in: reporting back");
            match self.visit() {
                Some(next) => outcome = next,
                None => break,
            }
        }
        Some(outcome)
    }

    /// Report a change with a check-in now, when one is due and a relay is bound. Not during an HTTP update, which
    /// shares the radio.
    fn report(&mut self) {
        if !self.report_due {
            return;
        }
        if self.device.with(|d| d.binding().is_none()) || self.device.status.ota.load(Relaxed) == 1 {
            self.report_due = false;
            return;
        }
        if self.check_in() == Some(link::Outcome::Removed) {
            self.show(Screen::Best, Reason::Manual);
        }
    }

    /// Greet the bound relay and take any new content. A delivered frame is refreshed after the link closes.
    /// Returns what the greeting's answer meant, or `None` when no answer arrived.
    fn visit(&mut self) -> Option<link::Outcome> {
        self.refresh_power();
        // This visit tells it.
        self.report_due = false;
        let d = self.device.clone();
        let binding = d.with(|d| d.binding().cloned())?;
        let began = millis();
        let opened = ble::check_in(&binding, &feed_watchdog);
        let answered = opened.and_then(|mut link| {
            let signal = link.rssi();
            remember_signal(signal);
            let hello = d
                .with(|d| d.hello(self.link_start(), signal))
                .map_err(|_| ble::Failure::Exchange)?;
            let answer = link.request(&hello)?;
            Ok((link, answer))
        });
        let (mut link, answer) = match answered {
            Ok(answered) => answered,
            Err(failure) => {
                if failure != ble::Failure::Exchange {
                    remember_signal(None);
                }
                warnln!("Check-in: {} after {} ms", failure.text(), millis() - began);
                remember_link(match failure {
                    ble::Failure::NotFound | ble::Failure::Radio => 6,
                    ble::Failure::Connect => 7,
                    ble::Failure::Security => 8,
                    ble::Failure::Exchange => 9,
                });
                RTC_LINK_MISSES.fetch_add(1, Relaxed);
                d.with(|d| d.event(seconds(), "Relay not reached"));
                return None;
            }
        };
        let accept_settings = !d.status.pending.load(Relaxed);
        let (before, outcome) = d.with(|d| {
            let before = d.settings_state();
            (
                before,
                d.link_answer(&answer, link.peer, false, seconds(), accept_settings),
            )
        });
        println!("Check-in: {outcome:?} after {} ms{}", millis() - began, signal_text());
        let misses = RTC_LINK_MISSES.swap(0, Relaxed);
        if misses > 0 {
            let plural = if misses == 1 { "" } else { "s" };
            println!("Check-in: relay reached again after {misses} failed attempt{plural}");
            d.with(|d| d.event(seconds(), "Relay reached again"));
        }
        let Ok(outcome) = outcome else {
            remember_link(5);
            return None;
        };
        if matches!(outcome, link::Outcome::Known | link::Outcome::Enrolled) {
            adopt_relay_time(&answer);
            self.remember_utc_offset(&answer);
            // Before content and firmware: a new image starts with the relay's settings already in place.
            self.take_settings(&mut link, &answer, before);
            self.tell_power_times(&mut link);
        }
        remember_link(match outcome {
            link::Outcome::Known | link::Outcome::Enrolled => 1,
            link::Outcome::Removed => 2,
            link::Outcome::Rejected(hopaganda_proto::link::Reject::Unknown) => 3,
            link::Outcome::Rejected(_) => 4,
            link::Outcome::Unexpected => 5,
        });
        let delivered = if outcome == link::Outcome::Known {
            self.sync(&mut link)
        } else {
            None
        };
        // New content first; firmware waits for a check-in with nothing to refresh.
        let installed = if outcome == link::Outcome::Known && delivered.is_none() {
            self.firmware(&mut link)
        } else {
            None
        };
        drop(link);
        if let Some(version) = installed {
            println!("Firmware: restarting into {version}");
            wait(100);
            esp_idf_svc::hal::reset::restart();
        }
        if outcome == link::Outcome::Removed {
            ble::forget(ble::radio(None));
        }
        if let Some((frame, fingerprint)) = delivered {
            self.show_frame(&frame, Some(fingerprint), Reason::Delivery);
            self.delivered = true;
        }
        Some(outcome)
    }

    /// Fetch the relay's settings if different and report any change, including local values dropped by the greeting.
    /// Sounds change at once, Wi-Fi and hostname at the next maintenance start, and other settings when next used.
    fn take_settings(&mut self, link: &mut ble::Link, answer: &[u8], before: hopaganda_proto::link::SettingsState) {
        use hopaganda_proto::link::{Request as Ask, encode_request};
        let Some(offer) = link::settings_offer(answer) else {
            return;
        };
        let d = self.device.clone();
        if offer.maintenance && !self.maintaining {
            println!("Maintenance: the relay asks for it");
            d.with(|d| d.event(seconds(), "Maintenance requested by the relay"));
            self.enter_maintenance = true;
        }
        if d.status.pending.load(Relaxed) {
            // An image on trial leaves the record as older firmware reads it, so a rollback still finds it.
            warnln!("Settings: relay settings wait until this image is confirmed");
            return;
        }
        if d.with(|d| d.settings_wanted(&offer)) {
            let fetched = encode_request(&Ask::Settings)
                .ok()
                .and_then(|ask| link.request(&ask).ok());
            match fetched.map(|record| d.with(|d| d.take_relay_settings(&record, seconds()))) {
                Some(Ok(())) => println!("Settings: took the relay's record"),
                Some(Err(e)) => eprintln!("Settings: relay record not taken ({e:?})"),
                None => eprintln!("Settings: relay record not received"),
            }
        }
        self.board.sounds = d.with(|d| d.settings().sounds);
        if d.with(|d| d.settings_state()) != before {
            // Greet again on the same link, so the relay sees the settings now held.
            let start = self.link_start();
            let greeting = d.with(|d| d.hello(start, link.rssi())).ok();
            if let Some(answer) = greeting.and_then(|hello| link.request(&hello).ok()) {
                let outcome = d.with(|d| d.link_answer(&answer, link.peer, false, seconds(), true));
                if outcome != Ok(link::Outcome::Known) {
                    println!("Settings: report answered {outcome:?}");
                }
            }
        }
    }

    /// Tell the relay since when this display runs on battery and when the battery was last full. A relay of an earlier
    /// version refuses the message, which is fine.
    fn tell_power_times(&self, link: &mut ble::Link) {
        use hopaganda_proto::link::{PowerTimes, Request as Ask, encode_request};
        let times = self.power_log.times();
        if times != PowerTimes::default()
            && let Ok(message) = encode_request(&Ask::PowerTimes(times))
        {
            let _ = link.request(&message);
        }
    }

    fn link_start(&self) -> hopaganda_proto::link::Start {
        if self.maintaining {
            hopaganda_proto::link::Start::Maintenance
        } else {
            link::start(self.start)
        }
    }

    /// Ask whether the relay offers display firmware and install a newer package. Returns the version to restart
    /// into. An older relay refuses the question, which reads as no offer.
    fn firmware(&mut self, link: &mut ble::Link) -> Option<String> {
        use hopaganda_proto::link::{Request as Ask, Response as Answer, decode_response, encode_request};
        let d = self.device.clone();
        if d.status.pending.load(Relaxed) || d.status.ota.load(Relaxed) == 1 {
            return None;
        }
        let (battery, power) = d.with(|d| (d.battery_mv, d.power));
        if !status::firmware_power_ok(battery, power) {
            // Not even asked: the relay offers again at a check-in with more charge or external power.
            warnln!(
                "Firmware: battery {:.2} V is below {:.2} V on battery power; not updating",
                f32::from(battery.unwrap_or(0)) / 1000.0,
                f32::from(status::FIRMWARE_MIN_MV) / 1000.0
            );
            return None;
        }
        let answer = link.request(&encode_request(&Ask::Firmware).ok()?).ok()?;
        let Ok(Answer::Firmware(offer)) = decode_response(&answer) else {
            return None;
        };
        let digest = hex(&offer.digest);
        let refused = self
            .maintenance
            .as_ref()
            .and_then(|n| nvs_text(n, FW_REFUSED))
            .is_some_and(|r| r == digest);
        let build = d.with(|d| d.build);
        let named = |version: &str, build: Option<[u8; 32]>| match build {
            Some(b) => format!("{version} build {}", crate::short_build(&b)),
            None => version.to_string(),
        };
        let offered = named(offer.version, offer.build);
        let forced = match link::firmware_choice(VERSION, build, &offer, refused) {
            link::FirmwareChoice::NotNewer | link::FirmwareChoice::Running => return None,
            link::FirmwareChoice::Refused => {
                warnln!("Firmware: relay offers {offered}, which failed its trial here; skipped");
                return None;
            }
            link::FirmwareChoice::Take => false,
            link::FirmwareChoice::Forced => true,
        };
        println!(
            "Firmware: relay offers {offered} ({} bytes{}); updating from {}",
            offer.bytes,
            if forced { ", forced" } else { "" },
            named(VERSION, build)
        );
        d.with(|d| d.event(seconds(), "Firmware update from relay started"));
        d.status.ota.store(1, Relaxed);
        // A dropped link reconnects and greets the relay again; the transfer goes on only after a normal answer.
        let start = self.link_start();
        let binding = d.with(|d| d.binding().cloned());
        let mut reconnect = || -> anyhow::Result<ble::Link> {
            let binding = binding.as_ref().ok_or_else(|| anyhow::anyhow!("no relay"))?;
            let mut link = ble::check_in(binding, &feed_watchdog).map_err(|f| anyhow::anyhow!("{}", f.text()))?;
            let hello = d
                .with(|d| d.hello(start, link.rssi()))
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
            let answer = link.request(&hello).map_err(|f| anyhow::anyhow!("{}", f.text()))?;
            match d.with(|d| d.link_answer(&answer, link.peer, false, seconds(), true)) {
                Ok(link::Outcome::Known) => Ok(link),
                outcome => anyhow::bail!("relay answered {outcome:?}"),
            }
        };
        match ota::over_link(link, &offer, &feed_watchdog, &mut reconnect) {
            Ok(()) => {
                if let Some(nvs) = &self.maintenance
                    && nvs.set_str(FW_TRIAL, &format!("{} {digest}", offer.version)).is_err()
                {
                    eprintln!("Firmware: cannot record the trial; maintenance will confirm the image instead");
                }
                d.with(|d| d.event(seconds(), "Firmware update installed"));
                Some(offer.version.to_string())
            }
            Err(e) => {
                eprintln!("Firmware: update to {} failed: {e:#}", offer.version);
                d.with(|d| d.event(seconds(), "Firmware update failed"));
                d.status.ota.store(-1, Relaxed);
                None
            }
        }
    }

    /// A relay-delivered image on trial proves itself by reaching the relay, in up to three check-ins. Otherwise it
    /// rolls back, and the package is never taken again.
    fn confirm_trial(&mut self, trial: &str) {
        println!("Firmware image from the relay on trial: confirming with a relay check-in");
        let reached = (0..3).any(|_| self.check_in().is_some());
        let healthy = reached && self.epd.is_some() && !cfg!(rollback_probe);
        let digest = trial.split_once(' ').map_or("", |(_, digest)| digest);
        let Ok(mut ota) = EspOta::new() else {
            return;
        };
        if healthy && ota.mark_running_slot_valid().is_ok() {
            if let Some(nvs) = &self.maintenance {
                let _ = nvs.remove(FW_TRIAL);
            }
            self.device.status.pending.store(false, Relaxed);
            println!("Firmware image confirmed after a relay check-in");
            self.device.with(|d| d.event(seconds(), "Firmware update confirmed"));
            // Ask again with settings writes enabled, so this wake can adopt the managed policy.
            self.check_in();
            return;
        }
        eprintln!("Firmware image unhealthy: rolling back");
        if let Some(nvs) = &self.maintenance {
            let _ = nvs.set_str(FW_REFUSED, digest);
            let _ = nvs.remove(FW_TRIAL);
        }
        let _ = ota.mark_running_slot_invalid_and_reboot();
    }

    /// Ask which frame to hold and fetch it if needed. Returns a newly stored frame for refresh after disconnect.
    fn sync(&mut self, link: &mut ble::Link) -> Option<(hopaganda_render::Frame, [u8; 32])> {
        use hopaganda_proto::link::{Request as Ask, Response as Answer, encode_request};
        let d = self.device.clone();
        let encode = |request: Ask<'_>| encode_request(&request).ok();
        let answer = link.request(&encode(Ask::Sync)?).ok()?;
        let offer = match hopaganda_proto::link::decode_response(&answer) {
            Ok(Answer::Offer(offer)) => offer,
            Ok(Answer::Current) => return None,
            other => {
                warnln!("Content: unexpected answer {other:?}");
                return None;
            }
        };
        match d.with(|d| d.plan_offer(&offer)) {
            link::OfferPlan::Refuse => {
                warnln!("Content: revision {} does not suit this panel; refused", offer.revision);
                d.with(|d| d.event(seconds(), "Relay offered an unsuitable frame"));
                None
            }
            link::OfferPlan::Adopt => {
                let state = d.with(|d| d.adopt(&offer)).ok()?;
                let _ = link.request(&encode(Ask::Stored(state))?);
                println!(
                    "Content: revision {} has the pixels already stored; adopted",
                    offer.revision
                );
                None
            }
            link::OfferPlan::Fetch => {
                let began = millis();
                let mut transfer = link::Transfer::new(offer).ok()?;
                let fetched = (|| {
                    while let Some(offset) = transfer.next() {
                        let fetch = encode(Ask::Fetch {
                            revision: offer.revision,
                            offset,
                        })?;
                        let answer = link.request(&fetch).ok()?;
                        match hopaganda_proto::link::decode_response(&answer) {
                            Ok(Answer::Chunk { offset, data }) => transfer.push(offset, data).ok()?,
                            other => {
                                warnln!("Content: relay answered {other:?} at byte {offset}");
                                return None;
                            }
                        }
                        feed_watchdog();
                    }
                    Some(())
                })();
                if fetched.is_none() {
                    warnln!("Content: transfer of revision {} failed", offer.revision);
                    remember_link(11);
                    d.with(|d| d.event(seconds(), "Content transfer failed"));
                    return None;
                }
                println!(
                    "Content: revision {} fetched, {} bytes in {} ms",
                    offer.revision,
                    offer.bytes,
                    millis() - began
                );
                let delivered = d.with(|d| d.deliver(transfer, seconds()));
                let Ok((frame, state)) = delivered else {
                    warnln!("Content: revision {} failed verification", offer.revision);
                    remember_link(11);
                    d.with(|d| d.event(seconds(), "Delivered frame failed verification"));
                    return None;
                };
                let _ = link.request(&encode(Ask::Stored(state))?);
                remember_link(10);
                Some((frame, state.fingerprint))
            }
        }
    }

    /// Show a code and wait for the operator to accept it on an enrolling relay. LEFT cancels.
    fn enroll(&mut self) {
        let d = self.device.clone();
        let ble = ble::radio(None);
        // An unpaired display keeps no bonds; stale ones would block a fresh pairing.
        ble::forget(ble);
        let deadline = millis() + link::ENROLL_S * 1000;
        let mut failures = link::MAX_PAIRING_FAILURES;
        let mut enrolled = false;
        let mut delivered = None;
        d.with(|d| d.event(seconds(), "Enrollment started"));
        'enroll: while millis() < deadline {
            if failures >= link::MAX_PAIRING_FAILURES {
                failures = 0;
                let code = ble::fresh_passkey();
                ble.security().set_passkey(code);
                println!("Enrollment code {}", link::passkey_text(code));
                let screen = screens::text_screen(
                    &format!("CODE {}", link::passkey_text(code)),
                    &[
                        "Open Displays on the relay page".into(),
                        "and enter this code.".into(),
                        String::new(),
                        format!("Display {}", d.id),
                        format!("Waiting up to {} min", link::ENROLL_S / 60),
                        "Press LEFT to cancel".into(),
                    ],
                );
                match screen {
                    Ok(frame) => self.show_frame(&frame, None, Reason::Manual),
                    Err(_) => break,
                }
            }
            feed_watchdog();
            if self.board.buttons().left {
                println!("Enrollment cancelled");
                break;
            }
            let found = match ble::find_enrolling(ble) {
                Ok(found) => found,
                Err(failure) => {
                    eprintln!("Enrollment scan: {}", failure.text());
                    break;
                }
            };
            let Some(address) = found else { continue };
            let attempt = ble::enroll(ble, address, &feed_watchdog).and_then(|mut link| {
                let signal = link.rssi();
                remember_signal(signal);
                let hello = d
                    .with(|d| d.hello(self.link_start(), signal))
                    .map_err(|_| ble::Failure::Exchange)?;
                let answer = link.request(&hello)?;
                Ok((link, answer))
            });
            match attempt {
                Ok((mut link, answer)) => {
                    let accept_settings = !d.status.pending.load(Relaxed);
                    let (before, outcome) = d.with(|d| {
                        let before = d.settings_state();
                        (
                            before,
                            d.link_answer(&answer, link.peer, true, seconds(), accept_settings),
                        )
                    });
                    match outcome {
                        Ok(link::Outcome::Enrolled) => {
                            enrolled = true;
                            adopt_relay_time(&answer);
                            self.remember_utc_offset(&answer);
                            self.take_settings(&mut link, &answer, before);
                            // Take the relay's content on the same link, so the panel goes straight to it.
                            delivered = self.sync(&mut link);
                            break 'enroll;
                        }
                        outcome => {
                            // Paired but not accepted: drop the half-made bond and keep looking.
                            println!("Enrollment answer: {outcome:?}");
                            ble::forget(ble);
                            failures += 1;
                        }
                    }
                }
                Err(failure) => {
                    println!("Enrollment: {}", failure.text());
                    if failure == ble::Failure::Security {
                        failures += 1;
                    }
                    ble::forget(ble);
                }
            }
        }
        remember_link(if enrolled { 1 } else { 6 });
        if enrolled {
            println!("Enrolled{}", signal_text());
            self.board.signal(1);
            // A managed relay serves content only once Politburo approves the display: come back early for it.
            RTC_AWAITING_CONTENT.store(delivered.is_none(), Relaxed);
            RTC_FOLLOW_UP_S.store(0, Relaxed);
        } else {
            d.with(|d| d.event(seconds(), "Enrollment ended without a relay"));
            self.board.signal(2);
        }
        // Replace the code with the delivered content, or the paired or unpaired identification.
        match delivered {
            Some((frame, fingerprint)) => {
                self.show_frame(&frame, Some(fingerprint), Reason::Delivery);
                self.delivered = true;
            }
            None => self.show(Screen::Best, Reason::Manual),
        }
    }

    fn show(&mut self, screen: Screen, reason: Reason) {
        let Some((frame, fingerprint)) = self.frame(screen) else {
            return;
        };
        self.show_frame(&frame, fingerprint, reason);
    }

    /// Keep the relay's UTC offset from an accepted `Welcome`, writing system NVS only when it changes.
    fn remember_utc_offset(&self, answer: &[u8]) {
        let Some(minutes) = link::relay_utc_offset(answer) else {
            return;
        };
        if UTC_OFFSET_MIN.swap(minutes.into(), Relaxed) != i32::from(minutes)
            && let Some(nvs) = &self.maintenance
        {
            println!("Clock: local time is UTC{:+}:{:02}", minutes / 60, (minutes % 60).abs());
            let _ = nvs.set_i16(UTC_OFFSET, minutes);
        }
    }

    /// When the content with `fingerprint` first appeared on the panel. With `stamp`, content new to the panel is
    /// stamped now, when the clock is set, and remembered in system NVS.
    fn content_at(&self, fingerprint: &[u8; 32], stamp: bool) -> Option<status::Moment> {
        let nvs = self.maintenance.as_ref()?;
        let key = hex(&fingerprint[..8]);
        if let Some(text) = nvs_text(nvs, CONTENT_AT)
            && let [stored, utc, offset] = text.split(' ').collect::<Vec<_>>()[..]
            && stored == key
        {
            return Some(status::Moment {
                utc: utc.parse().ok()?,
                offset_min: offset.parse().ok()?,
            });
        }
        if !stamp {
            return None;
        }
        let now = now_local()?;
        let _ = nvs.set_str(CONTENT_AT, &format!("{key} {} {}", now.utc, now.offset_min));
        Some(now)
    }

    /// Content with the status line over its bottom-left corner when the setting is on; local screens unchanged.
    fn with_status_line(
        &self,
        frame: &hopaganda_render::Frame,
        fingerprint: Option<[u8; 32]>,
    ) -> Option<hopaganda_render::Frame> {
        let fingerprint = fingerprint?;
        let (on, battery, power, revision) = self.device.with(|d| {
            (
                d.settings().status_line,
                d.battery_mv,
                d.power,
                d.stored().filter(|s| s.fingerprint == fingerprint).map(|s| s.revision),
            )
        });
        // Stamped whether or not the line is drawn, so turning it on later shows the right time.
        let updated = self.content_at(&fingerprint, true);
        if !on {
            return None;
        }
        let text = status::line(battery, power, &self.device.id, revision, updated);
        screens::status_overlay(frame, &text)
            .map_err(|e| eprintln!("Status line not drawn: {e:?}"))
            .ok()
    }

    /// A service screen with the status line, whatever the setting: the battery and the stored content's revision and
    /// arrival, read without stamping anything.
    fn with_service_status(&self, frame: hopaganda_render::Frame) -> hopaganda_render::Frame {
        let (battery, power, stored) = self
            .device
            .with(|d| (d.battery_mv, d.power, d.stored().map(|s| (s.revision, s.fingerprint))));
        let updated = stored.and_then(|(_, fingerprint)| self.content_at(&fingerprint, false));
        let text = status::line(
            battery,
            power,
            &self.device.id,
            stored.map(|(revision, _)| revision),
            updated,
        );
        screens::status_overlay(&frame, &text)
            .map_err(|e| eprintln!("Status line not drawn: {e:?}"))
            .unwrap_or(frame)
    }

    fn show_frame(&mut self, frame: &hopaganda_render::Frame, fingerprint: Option<[u8; 32]>, reason: Reason) {
        let overlaid = self.with_status_line(frame, fingerprint);
        let frame = overlaid.as_ref().unwrap_or(frame);
        let s = &self.device.status;
        let Some(epd) = &mut self.epd else {
            self.device.with(|d| d.event(seconds(), "Panel unavailable"));
            return;
        };
        s.panel_busy.store(true, Relaxed);
        self.board.led(true);
        let known = epd.known;
        let result = epd.show(frame);
        if epd.known && !known {
            storage::set_panel_known(self.maintenance.as_ref());
        }
        self.board.led(false);
        s.panel_busy.store(false, Relaxed);
        // Count the attempt even when it fails, so periodic wakes cannot retry a refresh before the next daily
        // refresh. A manual redraw still retries at once.
        RTC_LAST_REFRESH.store(clock(), Relaxed);
        RTC_MAGIC.store(RTC_VALID, Relaxed);
        match result {
            Ok(ms) => {
                s.refresh_ms.store(ms as u32, Relaxed);
                if let Ok(mut e) = s.refresh_error.lock() {
                    *e = None;
                }
                RTC_LOCAL_SCREEN.store(fingerprint.is_none(), Relaxed);
                println!("Panel refreshed in {ms} ms ({reason:?})");
                let applied = |d: &Display<Nvs, Partition>| d.applied_state().map(|a| (a.fingerprint, a.revision));
                let changed = self.device.with(|d| {
                    d.event(seconds(), "Panel refreshed");
                    let before = applied(d);
                    if let Some(fingerprint) = fingerprint
                        && d.applied(fingerprint, reason).is_err()
                    {
                        d.event(seconds(), "Applied state not saved");
                    }
                    applied(d) != before
                });
                // The relay learns what the panel shows at once, not at the next check-in.
                self.report_due |= changed;
            }
            Err(error) => {
                eprintln!("Panel refresh failed: {error:?}");
                let text = match error {
                    epd::PanelError::Bus => "bus",
                    epd::PanelError::NoBusy => "busy never asserted",
                    epd::PanelError::OtherPanel => "an E1001 panel, which this firmware cannot draw on yet",
                    epd::PanelError::UnknownPanel => "unknown panel, not drawn on",
                    epd::PanelError::Timeout => "busy timeout",
                };
                if let Ok(mut e) = s.refresh_error.lock() {
                    *e = Some(text);
                }
                self.device.with(|d| d.event(seconds(), "Panel refresh failed"));
            }
        }
    }

    /// Run maintenance until LEFT, idle or a green press. Returns whether green asked for pairing or a check-in.
    fn maintenance(&mut self, announce: bool) -> anyhow::Result<bool> {
        let d = self.device.clone();
        let s = &d.status;
        s.stop.store(false, Relaxed);
        self.maintaining = true;
        let wifi = match self.modem.take() {
            Some(modem) => wifi::start(modem, d.clone())
                .map_err(|e| eprintln!("Wi-Fi unavailable: {e}"))
                .ok(),
            None => None,
        };
        let server = http::start(d.clone())
            .map_err(|e| eprintln!("HTTP unavailable: {e}"))
            .ok();
        let started = seconds();
        d.last_activity.store(started as u32, Relaxed);
        let mut shown_access = false;
        let mut green = false;
        let green_hint = if d.with(|r| r.binding().is_some()) {
            "Press GREEN to check in"
        } else {
            "Press GREEN to pair"
        };
        let mut previous = self.board.buttons();
        self.board.signal(1);
        // Keep checking in at the configured interval, so content changes arrive while the display is serviced.
        let interval = || u64::from(d.with(|r| r.settings().checkin_s(r.power.is_some_and(Power::external))));
        let mut next_checkin = seconds() + interval();
        let mut next_power = seconds();
        loop {
            feed_watchdog();
            if seconds() >= next_power {
                next_power = seconds() + POWER_POLL_S;
                self.refresh_power();
                self.refresh_battery();
            }
            s.stack.store(
                unsafe { sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()) } as u32,
                Relaxed,
            );
            let buttons = self.board.buttons();
            let pressed = |now: bool, before: bool| now && !before;
            let mut leave = pressed(buttons.left, previous.left);
            if pressed(buttons.green, previous.green) && !green {
                // Leaves once an update trial has finished; the beep says the press was taken.
                green = true;
                self.board.signal(1);
            }
            leave |= green;
            if pressed(buttons.middle, previous.middle) {
                self.show(Screen::Diagnostics, Reason::Manual);
            }
            previous = buttons;

            match self.actions.try_recv() {
                Ok(Action::Show(screen, reason)) => self.show(screen, reason),
                Ok(Action::PanelE1002) => {
                    if let Some(epd) = &mut self.epd {
                        epd.known = true;
                        storage::set_panel_known(self.maintenance.as_ref());
                    }
                    self.show(Screen::Best, Reason::Manual);
                }
                Ok(Action::Identify) => self.board.signal(5),
                Ok(Action::Restart) => {
                    wait(500);
                    esp_idf_svc::hal::reset::restart();
                }
                Ok(Action::Leave) => leave = true,
                Ok(Action::CheckIn) => {
                    self.execute_link_press();
                    next_checkin = seconds() + interval();
                }
                Ok(Action::Report) => self.report_due = true,
                _ => {}
            }
            // The page's address on station Wi-Fi, never the setup network's. A new or lost address is reported, so the
            // relay links to the page within seconds.
            let address = match d.ip() {
                Some(IpAddr::V4(ip)) if s.network_ready.load(Relaxed) && !s.setup_ap.load(Relaxed) => Some(ip.octets()),
                _ => None,
            };
            if d.with(|r| std::mem::replace(&mut r.address, address)) != address {
                self.report_due = true;
            }
            if self.report_due && s.ota.load(Relaxed) != 1 {
                self.report();
                next_checkin = seconds() + interval();
            }
            // Never during an update: the radio is shared and the download must not stall.
            if seconds() >= next_checkin && s.ota.load(Relaxed) != 1 {
                if d.with(|r| r.binding().is_some()) {
                    println!("Maintenance: scheduled check-in");
                    if self.check_in() == Some(link::Outcome::Removed) {
                        self.show(Screen::Best, Reason::Manual);
                    }
                }
                next_checkin = seconds() + interval();
            }

            // Show how to reach the device once, when asked for or when the setup password is needed.
            if !shown_access && s.network_ready.load(Relaxed) && (announce || s.setup_ap.load(Relaxed)) {
                shown_access = true;
                // Scan to join the setup network, then to open the page. On a saved network only the page.
                let (lines, join, page) = match (s.ap.get(), s.setup_ap.load(Relaxed)) {
                    (Some((name, password)), true) => (
                        vec![
                            format!("Wi-Fi {name}"),
                            format!("Password {password}"),
                            "Open http://10.42.42.1/".into(),
                            green_hint.into(),
                            "Press LEFT to leave".into(),
                        ],
                        Some(hopaganda_render::qr::wifi_payload(name, password)),
                        Some("http://10.42.42.1/".to_string()),
                    ),
                    _ => {
                        let page = d.ip().map(|ip| format!("http://{ip}/"));
                        let lines = vec![
                            format!("Network {}", s.ssid.lock().map(|n| n.clone()).unwrap_or_default()),
                            format!("Open {}", page.as_deref().unwrap_or("http://?/")),
                            green_hint.into(),
                            "Press LEFT to leave".into(),
                        ];
                        (lines, None, page)
                    }
                };
                let codes: Vec<screens::Code<'_>> = [("Join", &join), ("Open", &page)]
                    .into_iter()
                    .filter_map(|(caption, text)| {
                        Some(screens::Code {
                            caption,
                            text: text.as_deref()?,
                        })
                    })
                    .collect();
                if let Ok(frame) = screens::access_screen("MAINTENANCE", &lines, &codes) {
                    let frame = self.with_service_status(frame);
                    self.show_frame(&frame, None, Reason::Manual);
                }
            }

            if s.pending.load(Relaxed) && seconds() - started >= 8 {
                let mut ota = EspOta::new()?;
                let healthy = !cfg!(rollback_probe) && s.http_listening.load(Relaxed) && self.epd.is_some();
                if !healthy || ota.mark_running_slot_valid().is_err() {
                    eprintln!("Firmware image unhealthy: rolling back");
                    return Err(ota.mark_running_slot_invalid_and_reboot().into());
                }
                s.pending.store(false, Relaxed);
                println!("Firmware image confirmed");
            }
            if server.as_ref().is_some_and(thread::JoinHandle::is_finished) {
                eprintln!("HTTP service stopped");
                s.http_listening.store(false, Relaxed);
                leave = true;
            }
            let (stay, idle) = self.device.with(|r| {
                let settings = r.settings();
                let low = policy::low_battery(r.battery_mv, r.power);
                (
                    policy::stays_awake(&settings, r.binding().is_some(), low),
                    settings.maintenance_idle_s,
                )
            });
            let quiet = (seconds() as u32).saturating_sub(d.last_activity.load(Relaxed));
            if s.ota.load(Relaxed) != 1 && !stay && quiet >= idle && seconds() - started >= u64::from(idle) {
                println!("Maintenance idle; leaving");
                leave = true;
            }
            // Deep sleep restarts the chip, so an unconfirmed image must finish its trial before leaving.
            if leave && !s.pending.load(Relaxed) {
                break;
            }
            wait(30);
        }
        if s.ota.load(Relaxed) == 1 {
            // Never sleep in the middle of an update.
            while s.ota.load(Relaxed) == 1 {
                feed_watchdog();
                wait(200);
            }
        }
        s.stop.store(true, Relaxed);
        if let Some(wifi) = wifi {
            let deadline = millis() + 5000;
            while !wifi.is_finished() && millis() < deadline {
                feed_watchdog();
                wait(50);
            }
        }
        // Pairing and check-in redraw on their own; skip a redraw that would only delay them.
        if RTC_LOCAL_SCREEN.load(Relaxed) && !green {
            self.show(Screen::Best, Reason::Manual);
        }
        // The page is gone: tell the relay, so it stops linking to it. Green checks in anyway.
        if d.with(|r| r.address.take()).is_some() && !green {
            self.report_due = true;
        }
        self.report();
        self.maintaining = false;
        Ok(green)
    }

    /// An early check-in while a newly paired display has no frame from its relay, or `None`. A delivered frame, an
    /// unpaired display or a crash loop ends the follow-ups.
    fn follow_up(&self, checkin_s: u32) -> Option<u32> {
        let bound = self.device.with(|d| d.binding().is_some());
        let awaiting = RTC_AWAITING_CONTENT.load(Relaxed) && bound && !self.delivered && self.abnormal_streak == 0;
        let next = awaiting
            .then(|| policy::next_follow_up(RTC_FOLLOW_UP_S.load(Relaxed), checkin_s))
            .flatten();
        RTC_AWAITING_CONTENT.store(next.is_some(), Relaxed);
        RTC_FOLLOW_UP_S.store(next.unwrap_or(0), Relaxed);
        next
    }

    fn sleep(&mut self, seconds: u64) -> ! {
        let button_only = self
            .device
            .with(|d| policy::button_wake_only(d.binding().is_some(), policy::low_battery(d.battery_mv, d.power)));
        // A held button would wake the device at once.
        let deadline = millis() + 15_000;
        while self.board.buttons().any() && millis() < deadline {
            feed_watchdog();
            wait(20);
        }
        self.board.led(false);
        if button_only {
            println!("Deep sleep until a button: the battery is low and there is no relay to check in with");
        } else {
            println!("Deep sleep for {seconds} s");
        }
        wait(50);
        unsafe {
            let mask = (1u64 << board::GREEN) | (1u64 << board::MIDDLE) | (1u64 << board::LEFT);
            for gpio in [board::GREEN, board::MIDDLE, board::LEFT] {
                sys::rtc_gpio_pullup_en(i32::from(gpio));
                sys::rtc_gpio_pulldown_dis(i32::from(gpio));
            }
            sys::esp_sleep_pd_config(
                sys::esp_sleep_pd_domain_t_ESP_PD_DOMAIN_RTC_PERIPH,
                sys::esp_sleep_pd_option_t_ESP_PD_OPTION_ON,
            );
            sys::esp_sleep_enable_ext1_wakeup_io(mask, sys::esp_sleep_ext1_wakeup_mode_t_ESP_EXT1_WAKEUP_ANY_LOW);
            if !button_only {
                sys::esp_sleep_enable_timer_wakeup(seconds * 1_000_000);
            }
            sys::esp_deep_sleep_start()
        }
    }
}
