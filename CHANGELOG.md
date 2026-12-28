# Changelog

## 2.3.0 (2026-12-28)

- Dependency updates.

## 2.2.1 (2026-12-27)

- Dependency updates.

## 2.2.0 (2026-12-23)

- **On USB power the display stays awake** between check-ins instead of going to deep sleep, with the radio idle. Buttons
  react at once. It restarts once a day, just before the daily refresh, which clears its memory. On battery nothing
  changes.
- When USB is unplugged the display notices within about a second, checks in and then sleeps as before. It could not
  notice that in deep sleep.
- The display remembers since when it runs on battery and when its battery was last full, and tells its relay. Relays from
  2.2.0 show it. Earlier relays work as before.
- A request to enter maintenance is no longer lost when the relay gives it at a second check-in right after a refresh.

## 2.1.0 (2026-12-23)

- The page's tabs have addresses, such as `/settings`, so that a reload stays where it was and bookmarks work.
- Every console line starts with a letter for its level, `I`, `W` or `E`, as those from ESP-IDF do. Something that failed
  and is retried, worked around or skipped is a `W`.

## 2.0.0 (2026-12-23)

Works with relays of earlier versions.

- Before its first drawing the display asks its panel's controller who it is, and stores the answer once it is an E1002.
  It draws nothing on an E1001, which this firmware cannot drive yet, or after an unclear answer, because the E1002's
  settings could damage another panel. Displays that have shown content before go on as they are. `PUT /api/v1/panel`
  overrides an unclear answer. The E1002 and the E1001 are to share one firmware.

## 1.5.2 (2026-12-23)

- Dependency updates only: `uuid` 1.30 and build tools. `libc` stays at 0.2.191.

## 1.5.1 (2026-12-22)

- `libc` is pinned to `=0.2.191` in `Cargo.toml`, so `cargo update` keeps it: 0.2.192 has no `flock` for ESP-IDF
  and esp-idf-sys does not compile with it.
- Built against hopaganda-proto 1.6.0, with no change to the display itself. As a newer version, relays offer it to
  displays that run another build of 1.5.0.

## 1.5.0 (2026-12-21)

- Check in early until the first frame arrives. A managed relay serves content only after Politburo approves the
  display, so a newly paired display used to wait a full check-in interval, up to half an hour on battery, or a press
  of green. It now checks in again after 30 s, doubling up to the regular interval. A delivered frame ends the
  follow-ups. The state lives in RTC memory, so a power-up starts over with its own check-in.

## 1.4.0 (2026-12-21)

- Dependency updates: `embuild` 0.33.8, which drops `filetime`. `libc` stays at 0.2.191: 0.2.192 has no `flock`
  for ESP-IDF, so esp-idf-sys does not compile with it.

## 1.3.0 (2026-12-21)

- No firmware changes. Released alongside relay 1.4.0, built against the current protocol and renderer.

## 1.2.0 (2026-12-21)

- Advertise BLE managed settings support. A managed greeting clears every local setting, locks the maintenance
  settings page and API across reboots, and reports an empty local mask. An accepted greeting without the flag
  allows local edits again. Green-button visits still check in normally.
- Persist the managed lock only after OTA confirmation. Older firmware cannot read a record containing an active
  lock. For a deliberate downgrade, have the relay clear the lock before installing the older image.

- Accept dotted and underscored hostnames from BLE and local settings, including the full 31-byte limit on DHCP.

## 1.1.2 (2026-12-19)

- Settings from the relay: Wi-Fi networks, admin token, power mode, check-in intervals and jitter, redraw, refresh
  hour, status line, maintenance timeout, stay-awake and sounds, with the display's name on the relay as hostname.
  Each setting is local or follows the relay (or the firmware default before the relay sends settings); a local
  value wins, and one equal to the relay's follows it again. The settings page marks each, with ↺ per setting,
  **Revert** and **Use relay**. The relay's record arrives at check-in before content and firmware, and survives
  removal. A record from older firmware keeps its values as local ones where they differ from the defaults. Needs a
  relay from the same change; with an older relay nothing changes.
- Rollback: firmware before this change cannot read a record holding the relay's settings or a hashed token, and
  runs read-only until a factory reset. An image on trial therefore takes no relay settings until it is confirmed,
  so a failed trial rolls back to a readable record.
- The admin token is stored as a salted PBKDF2-HMAC-SHA256 hash once a new token is set; checked tokens are
  remembered in RAM, as a check takes about a tenth of a second.
- Enters maintenance when the relay asks at a check-in, after taking that visit's settings and content. Pressing
  green to check in then shows the maintenance access screen; a timer wake keeps the content on the panel.
- The web page shows the display's name from its relay in bold, then its ID, in large type above the firmware line.
  The browser tab carries the name too. The line below now starts with `FIRMWARE` and no longer repeats the ID.
- Reports back at once: a delivered frame now on the panel, settings taken from the relay or saved on the page, and
  in maintenance the page's address as it comes and goes, so the relay links to the page. Settings taken on a link
  are reported on the same link; a refresh, with the link closed, is followed by a new check-in. Leaving
  maintenance checks in once more. The relay hears what the panel shows within seconds, not at the next check-in.
- A display with Wi-Fi but no relay stays in maintenance instead of sleeping. On battery below 3.5 V it sleeps and
  wakes only on a button.

- The SY6974B charger is read at each wake, before every check-in and every 5 s in maintenance (I2C 0x6b on
  GPIO39/40, read-only), so plugging USB in or out shows without a restart: on battery, charging, charged or
  external power without charging. It goes to the relay in the reordered `Hello`, to the console, the diagnostics
  screen, the web page's Battery card and the status line (`43%+` charging, `43%=` on external power).
- Power mode Auto now uses the USB check-in interval while the charger reports external power.
- Firmware from the relay is not even asked for on battery below 3.70 V (about 45 %); external power or a missing
  reading does not hold it back.
- The web page shows only the overview cards and the relay pairing until the admin token is accepted; the other
  tabs, panel buttons, check-in and events stay hidden instead of showing empty or default contents.
- A firmware transfer whose link drops reconnects to the relay in the same wake and resumes at the next missing
  chunk, instead of starting over at a later check-in. A relay answering busy is asked again after 3 s. Either goes
  on until 60 s pass without a new chunk (`FIRMWARE_RESUME_S`), so a busy moment beside another display's check-in
  no longer ends the update.
- Quieter console: NimBLE's and esp32-nimble's per-step GATT lines are off (warnings from NimBLE and errors stay).
  Link work shows as `Check-in:`, `Settings:`, `Content:` and `Firmware:` lines; the fast-link line appears only
  when the relay refuses part of it. The Wi-Fi libraries and esp-idf-svc log warnings and errors only; maintenance
  Wi-Fi shows as `Wi-Fi:` lines instead: joined with address and signal, not joined, lost, and off.
- The battery voltage is read at each wake (GPIO21 enables the divider on GPIO1, as Seeed documents it) and reported
  in `Hello`, the status API, the diagnostics screen and the web page, with a charge estimate from Seeed's curve.
- A status line over content in the bottom-left corner, `43% 0a1b2c3d4e5f #65 2026-12-19 14:05`: battery, display
  ID, revision and when that content first reached the panel, in the relay's local time. Unknown values show as
  `--%`, `#--` and `????-??-?? ??:??`. The setting `status_line`, on by default, turns it off; the stored frame is
  never changed. The diagnostics and maintenance screens always carry it, with the stored content's revision and
  arrival; text rows on local screens stop above it.
- The daily refresh happens at a local hour (`refresh_hour`, 3 by default) instead of 24 hours after the last
  refresh, using the UTC offset the relay sends. Without a set clock it falls back to a day after the last refresh.
  `maintenance_refresh_s` is read from older records and dropped.
- Hello announces the battery and local time features. The UTC offset and the content time are kept in system NVS,
  beside the display record, so a rollback to 1.0.0 still reads the record. Settings are stored only when changed
  from their defaults, for the same reason.
- The maintenance screen carries QR codes: on the setup network one to join it and one to open the web page, on a
  saved network one to open the page. Local screens set every line in one size, the largest that fits.

## 1.0.0 (2026-12-19)

The first release of the standalone system: relay, displays and no central service. Developed as 0.2.0.

- `Hello` carries the relay's signal strength measured on the open link; the console check-in line, the diagnostics
  screen and the web Last link card show it.
- The display takes its calendar time from its bound relay's `Welcome` when its clock is unset or two seconds off.
  ESP-IDF keeps the clock through deep sleep; RTC timestamps move with the step so ages stay right. The web overview
  (with the running OTA slot in the header), diagnostics screen and console show it.
- While maintenance Wi-Fi is joined, SNTP (default `pool.ntp.org` servers) sets the clock and the console says so.
  Once NTP has set the clock in this boot, the relay's time is only compared, never taken. The Last link card shows
  how far the relay's clock was from ours at the last check-in, against NTP or the local clock.
- Firmware updates through the relay: after a check-in with no new frame the display asks whether the relay offers
  firmware. It takes only a newer version that has not failed here, asks for a fast link (short interval, 2M PHY,
  long packets), fetches the package, inflates each 64 KiB block into the update slot and activates it once both
  digests and the application descriptor match. The new image restarts without a redraw and confirms itself by
  reaching the relay; otherwise it rolls back and the package is refused from then on. The console prints the offer,
  progress every 10 % with the rate, and the flash time. `./make_ota_image` also writes `firmware-disp.hgfw`.
- Builds: `Hello` carries the running image's ELF SHA-256. The boot line, firmware log lines, the diagnostics screen
  and the web header show its first eight hex digits (the full hash in the header's tooltip and `build` in
  `GET /status`). The display never takes a package of its own build, takes a forced offer of another build whatever
  the versions, and checks that the image it writes carries the offered build.
- The overview's Last link card shows the result and age on its main line, with the relay's signal and clock offset
  on smaller lines below; an unset Time card explains itself the same way.
- Check-ins from maintenance tell the relay so (link start reason 5).
- The record digest covers the stored state bytes, so a record from before a newly added field still loads.
- Every console line carries one time format: `(YYYY-MM-DD HH:MM:SS.sss)` in UTC, or `(up S.sss)` until the clock
  is set. Our lines get it from the crate's `println!`/`eprintln!`. ESP-IDF's log lines (log V2), the Wi-Fi
  libraries' and Rust `log` records are restamped by a print hook and a small logger that replaces `EspLogger`
  (it keeps ESP-IDF's per-tag levels). Lines from before the hook, at boot, show milliseconds since boot.
- The first check-in to reach the relay after failed ones prints `Check-in: relay reached again after N failed
  attempts` and logs a Relay reached again event.
- Maintenance checks in at the configured interval too (not during an update), so content arrives while serviced.
- OTA prints the URL, the version change and the hand-over; a new image on trial says when it is confirmed or rolled
  back.
- Content from the relay: after a check-in or enrollment the display syncs, fetches a new frame in chunks, verifies
  it like an upload, acknowledges it and refreshes after the link closes. Identical pixels only take the new revision.
- Removal by the relay also deletes the stored frame, so the panel shows the unpaired screen.
- Web page: Relay panel with a Check in now button, and Relay and Last link cards.
- OTA erases the slot as the image arrives, in 64 KiB blocks, instead of erasing 6 MiB first, and logs progress and
  the cause of a failure.
- BLE central with `esp32-nimble` 0.14 for link v1: passkey enrollment with the code on the panel, relay binding in
  the durable record, `Hello` check-ins on timer, power-up and green-press wakes, removal by the relay, and the last
  link result in diagnostics. Factory reset also deletes the bond.
- Green in maintenance leaves maintenance and pairs or checks in; the maintenance screen says so.
- ESP-IDF v6.1.1 with picolibc (`--cfg espidf_picolibc`), `esp-idf-sys` 0.39, `esp-idf-svc` 0.54, `sha2` 0.11.

## 0.1.0

- First Rust firmware for the E1002, not yet verified on hardware. ED2208-GCA driver with BUSY-confirmed full refresh,
  and a durable two-slot store for verified zlib frames.
- Wake policy that distinguishes power-up, reset, abnormal reset, timer and button. Button gestures, LED and buzzer
  feedback. Local identification, diagnostics and colour/rotation test screens.
- Maintenance mode with saved Wi-Fi or a protected setup network, an axum REST API, a gzipped web interface,
  development frame upload and HTTP OTA with rollback. The page header shows maintenance state with the idle
  countdown, and admin access as the display reports it.
- Local screens use hinted JetBrains Mono Bold at 24 px or more from the renderer, with a host PNG preview example.
- Earlier: E1002 hardware, lifecycle, BLE delivery, maintenance and power measurement plan.

This repository versions independently of the wire protocol.
