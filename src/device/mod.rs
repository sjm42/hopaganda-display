// SPDX-License-Identifier: MIT
//! ESP32-S3 services. The main task owns the panel, buttons and sleep. Maintenance adds Wi-Fi and HTTP threads
//! that reach display state only through short, serialized calls.
mod board;
mod epd;
mod http;
mod ota;
mod storage;
mod wifi;

use super::*;
use crate::policy::{Context, Plan, Reason, Screen, Start};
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
// Retained across deep sleep, reinitialized at power-up.
#[unsafe(link_section = ".rtc.data")]
static RTC_MAGIC: AtomicU32 = AtomicU32::new(0);
#[unsafe(link_section = ".rtc.data")]
static RTC_LAST_REFRESH: AtomicU32 = AtomicU32::new(0);
#[unsafe(link_section = ".rtc.data")]
static RTC_WAKES: AtomicU32 = AtomicU32::new(0);
#[unsafe(link_section = ".rtc.data")]
static RTC_LOCAL_SCREEN: AtomicBool = AtomicBool::new(false);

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
/// Seconds on the system clock, which ESP-IDF keeps running through deep sleep. Not calendar time.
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
        let (stay, idle) = self.with(|r| (r.settings().stay_awake, r.settings().maintenance_idle_s));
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
            "battery_mv":null, "commit":env!("DISPLAY_COMMIT"), "build":self.built,
            "pending":s.pending.load(Relaxed) as u8, "stay_awake":stay as u8, "idle_left_s":idle.saturating_sub(quiet)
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

struct Controller {
    device: Arc<Device>,
    board: Board,
    epd: Option<Epd>,
    maintenance: Option<EspDefaultNvs>,
    modem: Option<esp_idf_svc::hal::modem::Modem<'static>>,
    actions: Receiver<Action>,
    since_refresh: Option<u64>,
    abnormal_streak: u8,
    start: Start,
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
    drop(ota);
    let reset_reason = unsafe { sys::esp_reset_reason() };
    let (start, wake) = classify(reset_reason, unsafe { sys::esp_sleep_get_wakeup_cause() });
    let ext1 = if start == Start::Button {
        unsafe { sys::esp_sleep_get_ext1_wakeup_status() }
    } else {
        0
    };
    let rtc_valid = RTC_MAGIC.load(Relaxed) == RTC_VALID;
    RTC_WAKES.fetch_add(1, Relaxed);
    println!(
        "Hopaganda display {VERSION} IDF {} flash {flash_size} PSRAM {} slot {} start {wake}",
        idf_version(),
        unsafe { sys::esp_psram_get_size() },
        slot.label
    );

    let mut maintenance = storage::maintenance().ok();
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
    let display = loaded
        .or_else(|_| storage::restricted(id))
        .map_err(|e| anyhow::anyhow!("Storage: {e:?}"))?;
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
    let epd = Epd::new(epd::Pins {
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
        board.measure(woke)
    } else {
        Default::default()
    };
    let gesture = policy::gesture(held);
    let since_refresh = (rtc_valid && matches!(start, Start::Timer | Start::Button))
        .then(|| u64::from(clock().saturating_sub(RTC_LAST_REFRESH.load(Relaxed))));
    let plan = device.with(|d| {
        policy::plan(&Context {
            start,
            gesture,
            since_refresh_s: since_refresh,
            abnormal_streak,
            unverified_image: unverified,
            settings: d.settings(),
        })
    });
    println!(
        "Gesture {gesture:?} ({held:?}, sampled from {measured} ms), since refresh {since_refresh:?} s, plan {plan:?}"
    );

    let mut controller = Controller {
        device,
        board,
        epd,
        maintenance,
        modem: Some(p.modem),
        actions: rx,
        since_refresh,
        abnormal_streak,
        start,
    };
    controller.execute(plan, gesture == policy::Gesture::Maintenance)
}

impl Controller {
    fn execute(&mut self, plan: Plan, announce: bool) -> anyhow::Result<()> {
        match plan {
            Plan::Show(screen, reason) => self.show(screen, reason),
            Plan::CheckIn => {
                // No relay link exists in this release. Two short signals say "nothing to reach".
                self.device
                    .with(|d| d.event(seconds(), "Check-in requested; no relay link"));
                self.board.signal(2);
            }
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
                self.maintenance(announce)?
            }
            Plan::Sleep => {}
        }
        self.sleep()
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
                Ok(None) => screens::text_screen(
                    "HOPAGANDA",
                    &[
                        format!("Display {}", d.id),
                        "Not paired with a relay".into(),
                        String::new(),
                        format!("Firmware {VERSION}"),
                        "Hold LEFT + MIDDLE 3 s".into(),
                        "for maintenance".into(),
                    ],
                )
                .map(|f| (f, None)),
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
                    "Battery: not measured".into(),
                ];
                d.with(|r| screens::text_screen("DIAGNOSTICS", &r.diagnostics(&extra)))
                    .map(|f| (f, None))
            }
            Screen::TestPattern => screens::test_pattern().map(|f| (f, None)),
        };
        result.map_err(|e| eprintln!("Cannot build {screen:?}: {e:?}")).ok()
    }

    fn show(&mut self, screen: Screen, reason: Reason) {
        let Some((frame, fingerprint)) = self.frame(screen) else {
            return;
        };
        self.show_frame(&frame, fingerprint, reason);
    }

    fn show_frame(&mut self, frame: &hopaganda_render::Frame, fingerprint: Option<[u8; 32]>, reason: Reason) {
        let s = &self.device.status;
        let Some(epd) = &mut self.epd else {
            self.device.with(|d| d.event(seconds(), "Panel unavailable"));
            return;
        };
        s.panel_busy.store(true, Relaxed);
        self.board.led(true);
        let result = epd.show(frame);
        self.board.led(false);
        s.panel_busy.store(false, Relaxed);
        // Count the attempt even when it fails, so periodic wakes cannot retry a refresh faster than the
        // maintenance interval. A manual redraw still retries at once.
        RTC_LAST_REFRESH.store(clock(), Relaxed);
        RTC_MAGIC.store(RTC_VALID, Relaxed);
        self.since_refresh = Some(0);
        match result {
            Ok(ms) => {
                s.refresh_ms.store(ms as u32, Relaxed);
                if let Ok(mut e) = s.refresh_error.lock() {
                    *e = None;
                }
                RTC_LOCAL_SCREEN.store(fingerprint.is_none(), Relaxed);
                println!("Panel refreshed in {ms} ms ({reason:?})");
                self.device.with(|d| {
                    d.event(seconds(), "Panel refreshed");
                    if let Some(fingerprint) = fingerprint
                        && d.applied(fingerprint, reason).is_err()
                    {
                        d.event(seconds(), "Applied state not saved");
                    }
                });
            }
            Err(error) => {
                eprintln!("Panel refresh failed: {error:?}");
                let text = match error {
                    epd::PanelError::Bus => "bus",
                    epd::PanelError::NoBusy => "busy never asserted",
                    epd::PanelError::Timeout => "busy timeout",
                };
                if let Ok(mut e) = s.refresh_error.lock() {
                    *e = Some(text);
                }
                self.device.with(|d| d.event(seconds(), "Panel refresh failed"));
            }
        }
    }

    fn maintenance(&mut self, announce: bool) -> anyhow::Result<()> {
        let d = self.device.clone();
        let s = &d.status;
        s.stop.store(false, Relaxed);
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
        let mut shown_access = false;
        let mut previous = self.board.buttons();
        self.board.signal(1);
        loop {
            feed_watchdog();
            s.stack.store(
                unsafe { sys::uxTaskGetStackHighWaterMark(std::ptr::null_mut()) } as u32,
                Relaxed,
            );
            let buttons = self.board.buttons();
            let pressed = |now: bool, before: bool| now && !before;
            let mut leave = pressed(buttons.left, previous.left);
            if pressed(buttons.middle, previous.middle) {
                self.show(Screen::Diagnostics, Reason::Manual);
            }
            previous = buttons;

            match self.actions.try_recv() {
                Ok(Action::Show(screen, reason)) => self.show(screen, reason),
                Ok(Action::Identify) => self.board.signal(5),
                Ok(Action::Restart) => {
                    wait(500);
                    esp_idf_svc::hal::reset::restart();
                }
                Ok(Action::Leave) => leave = true,
                _ => {}
            }

            // Show how to reach the device once, when asked for or when the setup password is needed.
            if !shown_access && s.network_ready.load(Relaxed) && (announce || s.setup_ap.load(Relaxed)) {
                shown_access = true;
                let lines = match (s.ap.get(), s.setup_ap.load(Relaxed)) {
                    (Some((name, password)), true) => vec![
                        format!("Wi-Fi {name}"),
                        format!("Password {password}"),
                        "Open http://10.42.42.1/".into(),
                        String::new(),
                        "Press LEFT to leave".into(),
                    ],
                    _ => vec![
                        format!("Network {}", s.ssid.lock().map(|n| n.clone()).unwrap_or_default()),
                        format!(
                            "Open http://{}/",
                            d.ip().map_or_else(|| "?".into(), |ip| ip.to_string())
                        ),
                        String::new(),
                        "Press LEFT to leave".into(),
                    ],
                };
                if let Ok(frame) = screens::text_screen("MAINTENANCE", &lines) {
                    self.show_frame(&frame, None, Reason::Manual);
                }
            }

            if s.pending.load(Relaxed) && seconds() - started >= 8 {
                let mut ota = EspOta::new()?;
                let healthy = !cfg!(rollback_probe) && s.http_listening.load(Relaxed) && self.epd.is_some();
                if !healthy || ota.mark_running_slot_valid().is_err() {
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
            let (stay, idle) = self
                .device
                .with(|r| (r.settings().stay_awake, r.settings().maintenance_idle_s));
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
        if RTC_LOCAL_SCREEN.load(Relaxed) {
            self.show(Screen::Best, Reason::Manual);
        }
        Ok(())
    }

    fn sleep(&mut self) -> ! {
        let settings = self.device.with(|d| d.settings().clone());
        let seconds = policy::sleep_seconds(&settings, self.since_refresh, self.abnormal_streak, unsafe {
            sys::esp_random()
        });
        if self.abnormal_streak > 0
            && self.start != Start::Abnormal
            && let Some(nvs) = &self.maintenance
        {
            // A cycle that began normally and reached sleep ends the abnormal streak.
            let _ = nvs.remove("abnormal");
        }
        // A held button would wake the device at once.
        let deadline = millis() + 15_000;
        while self.board.buttons().any() && millis() < deadline {
            feed_watchdog();
            wait(20);
        }
        self.board.led(false);
        println!("Deep sleep for {seconds} s");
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
            sys::esp_sleep_enable_timer_wakeup(seconds * 1_000_000);
            sys::esp_deep_sleep_start()
        }
    }
}
