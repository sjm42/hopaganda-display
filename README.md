# Hopaganda Display

<img src="images/hopaganda-logo.png" alt="Hopaganda logo" width="420">

Rust firmware for a BLE-connected e-paper sign. The sign wakes, checks with its paired relay, stores a verified compressed image and drives the panel. It can redraw offline from flash. Start with the [project introduction](https://github.com/sjm42/hopaganda).

**1.0.0, running on one unit with one relay.** Rust firmware on ESP-IDF 6.1 for the Seeed
reTerminal E1002. With the espup `esp` toolchain and sibling `hopaganda-proto` and `hopaganda-render` checkouts, run
`cargo build` here, or `cargo build --release` for the size-optimized image. The firmware drives the six-colour panel,
stores verified frames durably, sleeps, and redraws offline from flash. A maintenance mode adds temporary Wi-Fi, a web
page, frame upload and development OTA. Since 1.0 it pairs with a relay by passkey and takes content and time over
BLE. The monochrome E1001 is a future target.

With a managed relay, BLE check-ins replace local settings overrides with relay policy and lock the local
settings page across reboots. The green button still checks in as usual.
[Managed settings](docs/bring-up.md#settings-from-the-relay)

| Stage | What to expect |
|---|---|
| 0.1.0 | Panel driver, durable two-slot frame store, wake policy and gestures, local screens, maintenance Wi-Fi, web UI, HTTP frame upload, OTA |
| 1.0.0 | Relay pairing and BLE frame delivery, time from the relay or NTP, signal reports, maintenance check-ins, firmware updates through the relay |
| 1.1.0 | Battery and charger state, status line, daily refresh, maintenance QR and settings inherited from a matching relay |
| 1.2.0 checkout | Settings locked by a managed relay, dotted and underscored hostnames. See the [changelog](CHANGELOG.md). |
| 2.0.0 | Asks the panel's controller who it is before the first drawing, and draws only on an E1002 |
| 2.1.0 | Page tabs with addresses, a level letter on every console line |
| 2.2.0 | Awake between check-ins on USB power, a check-in when USB is unplugged, since when it runs on battery and when it was last full |
| Later | Signed firmware packages |

- [Build, flash, use and hardware checks](docs/bring-up.md)
- [Hardware and test plan](docs/hardware-e1002.md)
- [Firmware and controls](docs/firmware-design.md)
- [Sleep and refresh policy](docs/power-management.md)
- [Shared frame and BLE contract](https://github.com/sjm42/hopaganda-proto/blob/master/docs/rendering.md) · [Enrollment](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md)
- [Contributing](AGENTS.md) · [Changelog](CHANGELOG.md) · [MIT](LICENSE)
