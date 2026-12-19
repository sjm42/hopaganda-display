# Sign behaviour

A sign owns one physical panel and a single relay association. It does not evaluate templates or contain the guest QR encoder. It needs a small local facility for enrollment, diagnostics and maintenance screens. Use ESP-IDF with Rust std, NimBLE and versioned NVS settings.

Follow the [firmware requirements](../AGENTS.md#firmware-requirements) for the application and its Cargo build.

## Lifecycle

- **Unpaired.** Show an enrollment screen with the device ID. Discover only relays in explicit enrollment mode. Confirm the selected pairing physically. Persist association only through the [approval flow](https://github.com/sjm42/hopaganda-proto/blob/master/docs/enrollment.md). In managed mode wait for central acceptance. On rejection forget the relay.
- **Associated.** Wake by RTC or button. Act as BLE central and GATT client. Authenticate the assigned relay, send state and reconcile settings even when the frame stays unchanged. Report model, firmware, physical pixels, format, palette, partial-refresh support, power/battery features and feedback capabilities at enrollment and after relevant upgrades.
- **Transfer.** Follow the [shared frame contract](https://github.com/sjm42/hopaganda-proto/blob/master/docs/rendering.md). Store the last usable compressed pixels and metadata locally. Discard incomplete candidates. Verify bounded decompression and fingerprint before acknowledgement. Keep desired and actually displayed state distinct.
- **Panel update.** Translate palette and packing, drive the panel, wait for hardware completion, power it down and record the applied revision. Disconnect BLE before a long refresh. Acknowledge actual completion at the next check-in. Never claim completion on BUSY timeout. Full redraw on ordinary reboot simplifies interruption recovery.
- **Recovery.** Continue showing last good content when disconnected. Request a complete frame after local corruption irrespective of revision. If none is usable, show a local state screen. Retry at the next interval with jitter.
- **Reset.** Require deliberate physical confirmation, no PIN. Clear credentials, bonds, settings, cached pixels and associations. Replace persistent old pixels with the enrollment screen. A move to another relay uses this process.

## Operator controls

Proposed assignments are green short press for immediate check-in, green long press for a full local redraw, middle for diagnostics and left for return. A deliberate combination of the two navigation buttons enters maintenance or enrollment. Reserve longer hold and confirmation for reset. Check actual wake sources before freezing gestures. Avoid repeat loops while a button is held.

Allow useful diagnostics such as ID, firmware, relay, battery, last link and refresh information. Brief sounds may confirm enrollment, manual actions or low battery. Normal content updates are silent. Identification can use LED or buzzer without cycling the panel.

Ordinary connections use BLE only. Physical maintenance can temporarily enable Wi-Fi for authenticated diagnostics and OTA. Exit back to the configured mode after use. USB remains available to the operator. The bound relay can also offer firmware over BLE ([design](https://github.com/sjm42/hopaganda-proto/blob/master/development/display-ota.md)); throughput, interruption behaviour and battery impact are not measured yet. Keep firmware distinct from the relay even on the same MCU family.

## 0.1.0 implementation

0.1 implements the panel, storage, wake and maintenance parts, and the relay binding and check-in greeting over BLE.
Frames do not travel over BLE yet. The record keeps the relay ID and identity address; the field is absent while
unpaired, so unpaired records stay readable by earlier 0.1 images. The portable core builds and tests on Linux: frame store, API, policy, panel
translation and screens. `src/device/` holds the ESP-IDF adapters.

- **Screens** draw single lines of JetBrains Mono with the renderer's `glyphs` API, into canonical six-colour
  frames. There is no wrapping or layout engine. Four bold strikes are linked: 56 and 40 for titles and labels,
  32 and 24 for body text. The strikes are hinted for monochrome output, and on the panel bold at 24 px or more
  reads clearly where regular and 20 px look thin and grey. The renderer's frame type, bounded decompression and
  fingerprint are linked as well. To preview the
  screens on Linux, run `cargo +stable run --target "$(rustc +stable --print host-tuple)" --example screens -- <dir>`.
- **Storage** keeps one SHA-256-checked NVS record (settings, frame metadata, applied state, events) and two raw frame
  slots. An unreadable record is never overwritten automatically. The sign runs read-only with defaults until a
  factory reset.
- **Applied state** changes only after a BUSY-confirmed refresh of exactly the stored fingerprint. A timeout or
  missing BUSY is reported as an error, not as completion.
- **Wake** uses ESP-IDF reset and wake causes. Deep sleep keeps the last refresh time in RTC memory. A power-up or
  reset redraws once. Timer wakes redraw only for the daily refresh: once the local hour `refresh_hour` has passed
  since the last refresh, counting failed attempts, or a day after it while the clock is unset. Three
  consecutive abnormal resets stop recovery redraws until a normal cycle completes. `min_redraw_s` takes effect with relay delivery, since 1.0.
- **Wi-Fi** runs only during maintenance, with no NVS-persisted driver state.
- **Time** comes from SNTP while maintenance Wi-Fi is joined, otherwise from the bound relay's `Welcome` on each
  check-in when the clock is unset or two seconds off. ESP-IDF keeps the clock through deep sleep, not through power
  loss. Either step moves the RTC timestamps by the same amount.
- **Randomness** comes only from `esp_fill_random()` or `getrandom`, which use the same hardware generator. Do not add
  a separately seeded Rust RNG. The generator is truly random only while Wi-Fi or BLE is running. With the radio off it
  is pseudo-random, which is acceptable for schedule jitter but not for secrets. Generate passwords, keys and nonces
  only while the radio is up. If a secret is ever needed with the radio off, wrap it in `bootloader_random_enable()`
  and `bootloader_random_disable()`, and keep ADC readings such as the battery outside that window.
