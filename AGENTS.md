# Contributor instructions for the E1002 sign

This repository holds the display firmware, released as 1.0.0; see [bring-up](docs/bring-up.md) for builds and hardware checks. Read the current [milestone](https://github.com/sjm42/hopaganda-proto/blob/master/development/milestones.md) before implementation. Follow the [shared workflow](https://github.com/sjm42/hopaganda-proto/blob/master/development/collaboration.md) and [review checklist](https://github.com/sjm42/hopaganda-proto/blob/master/development/review.md). Offline, find the shared guides under the sibling `hopaganda-proto/development/` directory.

## Firmware requirements

- Write the entire Hopaganda firmware application in Rust, including startup, board drivers and hardware adapters.
  Do not write, generate or add C or C++ source, headers, shims or custom native ESP-IDF components.
- Define a Rust `fn main()` for each firmware binary and build it with Cargo. For ESP-IDF builds, use `esp-idf-sys` with
  `binstart` and use `embuild` in `build.rs` to propagate the SDK configuration and linker arguments. Use the standard
  SDK and bootloader through this build flow.
- Prefer the high-level `esp-idf-svc` and HAL APIs. Use Rust SDK bindings when those APIs lack an operation. Keep
  ESP-IDF dependencies in the firmware crates.

## Ownership and checks

Read [board notes](docs/hardware-e1002.md), [power policy](docs/power-management.md) and the [frame contract](https://github.com/sjm42/hopaganda-proto/blob/master/docs/rendering.md). Own BLE central/client, panel conversion, wake policy, local maintenance and enrollment screens. No ordinary display-side network dependency or full layout engine. Start with E1002. Keep E1001 deferred.

Use the ESP Rust toolchain and a tested ESP-IDF for `xtensa-esp32s3-espidf`. Once the project exists run `cargo check`, `cargo clippy` and `cargo build --release` with target and version recorded. Test bounded decompression and packing on Linux where practical. The operator normally flashes via `ESPFLASH_PORT`. Confirm board and backup before requesting hardware steps. Never claim physical refresh on transfer alone.

Keep genuine power-on distinct from timer wake. Preserve valid pixels offline. Test colour bars, orientation, durable replacement, pairing and delayed reports. Measure sleep before optimizing. Short development polling must not force rapid panel cycles. Keep results and assumptions separate.

## Working agreements

- One writer per repository. Inspect status and preserve unrelated edits. Use adjacent checkouts for local path dependencies. Bring cross-component changes to the protocol owner with a reproducer and compatibility impact.
- English, Rust 2024, snake_case modules, CamelCase types, 120-column formatting and consistent imports. Use `cargo fmt --check` and Clippy when a manifest exists. Avoid panic, expect and unwrap in operational paths. Favor focused local tests and justified dependencies. No CI or container requirement.
- Retain the MIT license for project work and preserve third-party notices. Use SPDX identifiers where appropriate. Keep private branding, infrastructure secrets, real backups and installation data out of Git. Public fixtures are fictional.
- Verify changes and inspect the staged diff before any local commit. No remote pushes, tags or history rewrites without explicit direction. Report the exact checks, commits, dependency revisions and remaining hardware gaps. Update relevant documentation when behaviour changes.
