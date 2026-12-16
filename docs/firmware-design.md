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

Ordinary connections use BLE only. Physical maintenance can temporarily enable Wi-Fi for authenticated diagnostics and OTA. Exit back to the configured mode after use. USB remains available to the operator. Defer BLE OTA until throughput, interruption behaviour and battery impact are measured. Keep firmware distinct from the relay even on the same MCU family.
