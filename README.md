# Hopaganda Display

<img src="images/hopaganda-logo.png" alt="Hopaganda logo" width="420">

Rust firmware for a battery-powered e-paper sign, the Seeed reTerminal E1002. It checks in with its paired
[relay](https://github.com/sjm42/hopaganda-relay) over BLE, stores the picture and shows it. Start with the
[project introduction](https://github.com/sjm42/hopaganda).

## Features

**Pictures**
- **Six-colour 7.3" e-paper,** 800 × 480. It redraws only when something changed, and once a night to keep the panel
  healthy.
- **Two checked picture slots in flash,** so a broken transfer never harms the picture it has.
- **Works offline.** The picture stays without power, and it can be redrawn without the relay.
- **Status line,** if you want it: battery, display ID, revision and time of the last change.

**Power**
- **Sleeps on battery** and checks in about every 30 minutes. **On USB it stays awake** and checks in every one to three
  minutes. Both are adjustable.
- **Knows its battery:** charge, charging, since when it runs on battery and when it was last full. It tells the relay
  at once when USB is unplugged.

**Relay**
- **Paired by code:** the display shows a six-digit code that you type on the relay or in Politburo. The link is
  encrypted.
- **Gets time, name, settings and firmware from its relay.** Settings can also be local, unless Politburo manages the
  relay.
- **Updates over the air,** checked by SHA-256 and rolled back if the new version fails. Interrupted updates resume, and
  a low battery postpones them.
- **Reports its state:** what is on the panel, power, signal both ways and firmware.

**On site**
- **Three buttons:** check in now, redraw, diagnostics, maintenance, factory reset. Beeps confirm.
- **Maintenance mode** with temporary Wi-Fi and a web page, reached by scanning two QR codes.
- **Checks its panel** before the first drawing. The monochrome E1001 is recognised but not driven yet.

[How it works, in diagrams](https://github.com/sjm42/hopaganda-politburo/blob/master/docs/flows.md)

## Build

With the espup `esp` toolchain and sibling `hopaganda-proto` and `hopaganda-render` checkouts, run
`cargo build` here, or `cargo build --release` for the size-optimized image. It uses ESP-IDF 6.1.

With a managed relay, BLE check-ins replace local settings overrides with relay policy and lock the local
settings page across reboots. The green button still checks in as usual.
[Managed settings](docs/bring-up.md#settings-from-the-relay)

## Releases

| Release | What it brought |
|---|---|
| 0.1.0 | Panel driver, durable two-slot frame store, wake policy and gestures, local screens, maintenance Wi-Fi, web UI, HTTP frame upload, OTA |
| 1.0.0 | Relay pairing and BLE frame delivery, time from the relay or NTP, signal reports, maintenance check-ins, firmware updates through the relay |
| 1.1.0 | Battery and charger state, status line, daily refresh, maintenance QR and settings inherited from a matching relay |
| 1.2.0 | Settings locked by a managed relay, dotted and underscored hostnames. See the [changelog](CHANGELOG.md). |
| 2.0.0 | Asks the panel's controller who it is before the first drawing, and draws only on an E1002 |
| 2.1.0 | Page tabs with addresses, a level letter on every console line |
| 2.2.0 | Awake between check-ins on USB power, a check-in when USB is unplugged, since when it runs on battery and when it was last full |
| Later | The monochrome E1001, signed firmware packages |

- [Build, flash, use and hardware checks](docs/bring-up.md)
- [Hardware and test plan](docs/hardware-e1002.md)
- [Firmware and controls](docs/firmware-design.md)
- [Sleep and refresh policy](docs/power-management.md)
- [Shared frame and BLE contract](https://github.com/sjm42/hopaganda-proto/blob/master/docs/rendering.md) ·
  [Enrollment](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md)
- [Contributing](AGENTS.md) · [Changelog](CHANGELOG.md) · [MIT](LICENSE)
