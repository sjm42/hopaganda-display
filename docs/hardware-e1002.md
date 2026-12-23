# reTerminal E1002

**Vendor reference, awaiting local validation.** The [E1002 guide](https://wiki.seeedstudio.com/getting_started_with_reterminal_e1002/) identifies an ESP32-S3, 32 MB flash, 8 MB PSRAM, a 7.3-inch 800 × 480 Spectra 6 colour panel and a 2,000 mAh battery. Target `xtensa-esp32s3-espidf`. There is no partial refresh on this model. See [model comparison](https://wiki.seeedstudio.com/reterminal_e10xx_main_page/).

| Function | Starting point |
|---|---|
| Panel SPI | Clock GPIO7, MOSI GPIO9. The Seeed ESPHome preset is `Seeed-reTerminal-E1002`. |
| Panel control | Candidate CS GPIO10, DC GPIO11, reset GPIO12, BUSY GPIO13 active low. Verify pin definitions, rail sequencing, BUSY polarity and colour LUT against the actual E1002 revision before driving. |
| User buttons | Active low. Green/right GPIO3, middle GPIO4, left GPIO5. |
| Feedback | Inverted LED on GPIO6 and buzzer on GPIO45 |
| Battery | GPIO21 high switches a ½ divider onto GPIO1 (ADC1 channel 0), read at 12 dB, per Seeed's cookbook. The charge curve is Seeed's from its ESPHome guide. |
| Charger | SY6974B (BQ25601 register map) at I²C 0x6b on SDA GPIO39, SCL GPIO40, read-only: REG08 VBUS_STAT, CHRG_STAT and PG_STAT, REG0A VBUS_GD. From the [FrameOS](https://github.com/FrameOS/frameos/pull/617) bench notes and Seeed's V1.2 schematic as they cite it; Seeed's guide does not document it. Awaiting a reading on our unit. In the V1.2 schematic its interrupt goes only to test point TP4 and its status output only to the red LED, so USB coming or going cannot wake the ESP32 from deep sleep. |
| I²C | SDA GPIO19, SCL GPIO20. Do not copy the relay's USB pin assumptions. |
| Serial | USB-C enumerates as a CH340 bridge (`1a86:7523`, no serial number) to UART0, RX GPIO44 and TX GPIO43. The console runs at 115200. Native USB-Serial/JTAG is not on the connector. |

Use [Seeed's peripheral cookbook](https://wiki.seeedstudio.com/reterminal_e10xx_with_arduino_peripherals/), [E1002 ESPHome example](https://wiki.seeedstudio.com/reterminal_e10xx_with_esphome/) and [panel cookbook](https://wiki.seeedstudio.com/reterminal_e10xx_with_arduino/). Keep model-specific command tables, power control, packing and BUSY completion checks in the display driver. Confirm sources and license terms before adapting any third-party implementation.

## Bring-up order

1. On a designated board confirm factory operation, USB device, chip and flash size. Before replacement, preserve a private full backup of at least one sign. Only for a confirmed 32 MiB unit use `espflash read-flash --port "$ESPFLASH_PORT" --chip esp32s3 0x0 0x2000000 factory.bin` outside the repositories. Verify size and duplicate read. Vendor demo firmware is not a substitute for a device snapshot.
2. Validate buttons, timing, power detection and sleep/wake before measuring current. Record internal heap and PSRAM. Avoid unnecessary disassembly.
3. Verify a six-colour fixture, physical corner labels, orientation, full refresh completion and panel shutdown. Measure BUSY rather than sleeping a hard-coded duration. Vendor figures vary between [15–20 seconds](https://wiki.seeedstudio.com/reterminal_e10xx_main_page/) and [25–30 seconds](https://www.seeedstudio.com/reTerminal-E1002-p-6533.html).
4. Exercise a stored zlib fixture, corrupt data, cold recovery and an interrupted transfer. Then pair with a real relay and compare the panel with Linux previews. Test QR scans at intended viewing distance.
5. Rollback-capable application storage and a separate frame area are reserved in `partitions.csv` (two 6 MiB slots, 512 KiB NVS, two 512 KiB frame slots). Revisit after measuring the image and the worst-case compressed frame. 0.1 checks are listed in [bring-up](bring-up.md#hardware-checks).

## Observed on hardware

- 2026-12-23: the controller answers command `0x70` on its data line with `01 01 04 00 00 00 00`, at 1 and 4 MHz and
  after every reset, although the ED2208 data sheet has no such command. `0x71` answers `02`. Without a command the line
  reads `ff`. The UC8179 of the E1001 answers `0x70` with seven bytes ending in `0c`, by its data sheet.

First unit, 2026-12-17, display 0.1.0 (uncommitted development tree), powered and flashed over USB-C:

- ESP32-S3 revision v0.2 with 40 MHz crystal. Winbond 32 MiB flash runs in DIO at 80 MHz. AP Memory 8 MiB octal PSRAM
  runs at 80 MHz and passes the memory test. USB-C enumerates as a CH340 (`1a86:7523`) wired to UART0.
  The CH340 resets the chip through its EN pin, and the chip reports that as `POWERON`. Firmware cannot tell a monitor
  or flasher reset from a real power-up, so both redraw once.
- The factory image has a 500 KiB NVS at 0x9000, two 12 MiB app slots and a 6 MiB SPIFFS. Only about 2 MiB is
  written. Two full reads at 921600 baud took 6 min 56 s each and were identical.
- The panel driver works as written. BUSY is active low, and the ED2208 initialization table taken from Zephyr is
  accepted. A full power-up refresh took 33.0 s, measured from the refresh command until BUSY released. During the
  refresh the panel flashes for that whole time, which is normal for this panel type.
- The colour bars render white, black, red, yellow, blue, green in canonical order. The corner labels and arrow show
  that canonical row 0 is the physical top edge, with no rotation. By eye, the white bar matches the white background,
  though phone photos exaggerate the difference. Green reads as a dark teal.
- A frame uploaded over HTTP was stored and shown. With random data written over both frame slots, the next
  restart drew the invalid-image screen. Sending the same frame again, with the same fingerprint, recovered it.
- The middle button draws diagnostics after a deep-sleep wake. Left + middle enters maintenance. Station Wi-Fi and
  the web interface work.

Same unit, 2026-12-17/18, display 0.2.0 (uncommitted tree) with a relay 0.2.0:

- HTTP OTA from maintenance works, into the other slot (`ota_1`), with the trial confirmed after restart.
- BLE passkey pairing, check-ins on timer and in maintenance, frame delivery, `Current` answers and removal by the
  relay work. A visit without new content takes about 0.8 s.
- All five templates and `[center]` look as previewed. A phone joined the guest network from the panel's Wi-Fi QR
  code.
- With the relay off, the display kept its picture and logged `Relay not reached` at each check-in, without panel
  cycles. Powered off and on, it redrew the stored image once and beeped; the clock was unset until the relay
  returned and the first check-in set it. Its web page worked throughout.
- Signal reports: the relay heard the display at −50 to −73 dBm and the display heard the relay at −52 to −76 dBm
  at bench distance, varying visit to visit.

- Firmware through the relay over BLE, 2026-12-18, forced from a 0.2.2 build to 1.0.0 in maintenance at close range:
  1,329,535 bytes in 212.5 s (6.3 kB/s). The new image restarted without a redraw, reached the relay at its first
  check-in, confirmed itself and fetched the current frame.

- Two displays on one relay, 2026-12-19, display 1.1 development builds: a BLE firmware update finished while the
  other display checked in and fetched content. A 3,094-byte frame took 1.3–1.4 s over BLE, a refresh 32.9 s and a
  report-back check-in after it 0.9–1.0 s. The relay's name for a display showed on its page.

Open: sleep current, power loss during a slot write, rollback image, battery operation, range.

Record board revision, firmware commit, ambient conditions, supply, test method and observed results. Sleep current and transfer speed at an installation's normal range remain open.
