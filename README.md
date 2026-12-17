# Hopaganda Display

<img src="images/hopaganda-logo.png" alt="Hopaganda logo" width="420">

Planned Rust firmware for a BLE-connected e-paper sign. The sign wakes, checks with its assigned relay, stores a verified compressed image and drives the panel. It can redraw offline from flash.

**0.1.0 development build, not yet verified on hardware.** Rust firmware on ESP-IDF 6.1 for the Seeed
reTerminal E1002. With the espup `esp` toolchain and sibling `hopaganda-proto` and `hopaganda-render` checkouts, run
`cargo build` here, or `cargo build --release` for the size-optimized image. The firmware drives the six-colour panel,
stores verified frames durably, sleeps, and redraws offline from flash. A maintenance mode adds temporary Wi-Fi, a web
page, frame upload and development OTA. BLE pairing and delivery from a relay follow in 0.2. The monochrome E1001 is a
future target.

| Stage | What to expect |
|---|---|
| 0.1.0 development | Panel driver, durable two-slot frame store, wake policy and gestures, local screens, maintenance Wi-Fi, web UI, HTTP frame upload, OTA |
| 0.2.0 planned | Relay pairing and BLE frame delivery, battery measurement |

- [Build, flash, use and hardware checks](docs/bring-up.md)
- [Hardware and test plan](docs/hardware-e1002.md)
- [Firmware and controls](docs/firmware-design.md)
- [Sleep and refresh policy](docs/power-management.md)
- [Shared frame and BLE contract](https://github.com/sjm42/hopaganda-proto/blob/master/docs/rendering.md) · [Enrollment](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md)
- [Contributing](AGENTS.md) · [Changelog](CHANGELOG.md) · [MIT](LICENSE)
