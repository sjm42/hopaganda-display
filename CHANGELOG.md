# Changelog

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
