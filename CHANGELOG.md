# Changelog

## 0.1.0 (unreleased)

- ESP-IDF v6.1.1 with picolibc (`--cfg espidf_picolibc`), `esp-idf-sys` 0.39, `esp-idf-svc` 0.54, `sha2` 0.11.
- First Rust firmware for the E1002, not yet verified on hardware. ED2208-GCA driver with BUSY-confirmed full refresh,
  and a durable two-slot store for verified zlib frames.
- Wake policy that distinguishes power-up, reset, abnormal reset, timer and button. Button gestures, LED and buzzer
  feedback. Local identification, diagnostics and colour/rotation test screens.
- Maintenance mode with saved Wi-Fi or a protected setup network, an axum REST API, a gzipped web interface,
  development frame upload and HTTP OTA with rollback. The page header shows maintenance state with the idle
  countdown, and admin access as the sign reports it.
- Local screens use hinted JetBrains Mono Bold at 24 px or more from the renderer, with a host PNG preview example.
- Earlier: E1002 hardware, lifecycle, BLE delivery, maintenance and power measurement plan.

This repository versions independently of the wire protocol.
