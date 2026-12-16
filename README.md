# Hopaganda Display

<img src="images/hopaganda-logo.png" alt="Hopaganda logo" width="420">

Planned Rust firmware for a BLE-connected e-paper sign. The sign wakes, checks with its assigned relay, stores a verified compressed image and drives the panel. It can redraw offline from flash.

**Design stage.** The first hardware target is the Seeed reTerminal E1002. Firmware, power measurements and driver validation are pending. The monochrome E1001 is a future target. Ordinary use requires a relay, with no central server or display-side Wi-Fi required.

- [Hardware and test plan](docs/hardware-e1002.md)
- [Firmware and controls](docs/firmware-design.md)
- [Sleep and refresh policy](docs/power-management.md)
- [Shared frame and BLE contract](https://github.com/sjm42/hopaganda-proto/blob/master/docs/rendering.md) · [Enrollment](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md)
- [Contributing](AGENTS.md) · [Changelog](CHANGELOG.md) · [MIT](LICENSE)
