# Bring-up and development use

**0.1.0 development build.** It is not yet verified on hardware. Every item in [hardware checks](#hardware-checks)
is open until it is recorded with a board revision, firmware commit and observation.

## Build

The build needs the espup `esp` toolchain, `ldproxy`, `espflash` 4.x, and sibling `hopaganda-proto` and
`hopaganda-render` checkouts. `rust-toolchain.toml` and `.cargo/config.toml` select the toolchain and the
`xtensa-esp32s3-espidf` target, so plain `cargo build` builds the firmware. Embuild downloads ESP-IDF v6.1.1 into
`.embuild/` on first use. `cargo build --release` builds the size-optimized image, which needs about 1.8 MB of a
6 MiB application slot.

Host tests cover the frame store, API, wake policy, panel colour translation and local screens:

```sh
cargo +stable test --target "$(rustc +stable --print host-tuple)"
```

The web interface is three readable files, `web/index.html`, `web/index.css` and `web/app.js`. `build.rs` gzips them
with the favicon and logo into the image. Browsers that refuse gzip get 406.

## Flash and monitor

Flash only a unit whose 32 MiB flash and full private backup are confirmed (see [hardware](hardware-e1002.md)). The USB-C
port reaches the ESP32-S3 through a CH340 USB-serial bridge. Use the stable `/dev/serial/by-id/` path, which has no
serial number and so does not tell two connected signs apart:

```sh
ESPFLASH_PORT=/dev/serial/by-id/... ./flash
ESPFLASH_PORT=/dev/serial/by-id/... ./monitor
./make_ota_image            # writes firmware-disp.bin in the checkout (Git ignores it)
./make_ota_image rollback   # an image that refuses to confirm itself, for the rollback test
```

`./flash` writes the bootloader, `partitions.csv` and `ota_0`, and erases `otadata`. It uses DIO flash mode, which
works on every quad or octal part. It leaves the `nvs`, `display` and `frames` partitions intact. On a unit that has
never run this firmware, add `E1002_FIRST_FLASH=1` once to erase `nvs`, `display` and `frames` too. They hold leftover
vendor data, and the sign would otherwise treat the area as a damaged record and run read-only until a factory reset.
The factory layout is a 500 KiB NVS at 0x9000, two 12 MiB app slots at 0x90000 and 0xc90000, and a 6 MiB SPIFFS at
0x1890000. Only about 2 MiB of the 32 MiB is written: the bootloader, the app in the first slot, and a few NVS and
SPIFFS sectors.

Verify a full backup on the chip instead of reading it twice. `espflash checksum-md5 0x0 0x2000000` makes the
flasher compute the MD5 on the device, which must match `md5sum` of the file. Restore with `espflash write-bin 0x0`
and the backup file.

| Partition | Size | Use |
|---|---|---|
| `nvs` | 24 KiB | System NVS: abnormal-reset streak and interrupted-reset marker |
| `otadata`, `phy_init` | | Standard |
| `ota_0`, `ota_1` | 6 MiB each | Rollback-capable application slots |
| `display` | 512 KiB NVS | Settings, frame metadata, applied state and events in one SHA-256-checked record |
| `frames` | 1 MiB raw | Two 512 KiB slots. A new frame goes to the inactive slot and is read back before the record switches. |

## Using the sign

The sign sleeps between wakes. Power-up and reset show the best image: the stored frame, an identification screen
when none exists, or an invalid-image screen when the stored stream fails verification. Hold **left + middle** for
3 s to enter maintenance. One beep marks the threshold.

Maintenance tries the saved Wi-Fi networks in order. If none connects, it opens a WPA2 setup network named
`Hopaganda-D-<last six ID digits>` with a fresh password, shown on the panel and the USB console. Open
`http://10.42.42.1/` there. On the setup network an untokened sign accepts administration, so set an admin token
before adding networks. Elsewhere every endpoint except `GET /api/v1/status` needs the token. Leave with the **left**
button, the web page, or after the idle timeout (15 minutes by default). The panel then returns to the stored image if
maintenance replaced it. The development setting **Stay in maintenance** keeps the sign awake and serving.
After a restart it still draws the best image once before entering maintenance.

The page header shows two badges. The maintenance badge shows the time left before the idle timeout, or a stay-awake,
update or leaving state. It turns to **Offline** when the sign stops answering. The access badge shows **Admin** only
when the sign accepts the entered token, and **Admin · no token set** on an open setup network. A rejected token is
cleared. Status and event polling do not count as activity, so an open page does not hold the sign awake.

Development frames go through the **Image** tab, or with curl. The renderer can export a fixture:

```sh
cd ../hopaganda-render
cargo run --example frame --features fixtures -- wifi-logo /tmp/frame.zlib   # prints the curl line
```

The sign verifies the complete stream (bounded zlib, exact length, palette indices, optional fingerprint) before it
writes the inactive slot. Identical pixels with a new revision update only the metadata and cause no refresh. The API
returns 202 once the frame is durably stored. A refresh counts as applied only after BUSY asserts and then releases.
The overview card and `GET /api/v1/status` show the `applied` revision.

| Gesture | When | Action |
|---|---|---|
| Green short | Asleep | Check-in. With no relay in 0.1, two short signals and no redraw. |
| Green ≥ 1.5 s | Asleep | Full redraw of the best image |
| Middle | Asleep or maintenance | Diagnostics screen |
| Left | Asleep | Redraw the best image. In maintenance, leave. |
| Left + middle ≥ 3 s | Any wake | Maintenance with Wi-Fi |
| Left + middle ≥ 10 s, then green within 8 s | Any wake | Factory reset. Three beeps, then restart to the identification screen. |

## API

All requests need `X-Hopaganda: 1`. Administrative requests also need `Authorization: Bearer <token>`.

| Method and path | Purpose |
|---|---|
| `GET /api/v1/status` | Public summary and metrics; `admin` says if the token works |
| `GET /api/v1/events` | Recent events, uptime-stamped |
| `GET`, `PUT /api/v1/settings` | Settings without secrets. Omitted passwords keep the saved value for that SSID. |
| `GET /api/v1/frame` | Stored frame metadata |
| `GET /api/v1/frame/data` | The stored zlib stream |
| `PUT /api/v1/frame?format=3&width=800&height=480[&fingerprint=…][&revision=…]` | Store and show a frame, up to 256 KiB |
| `POST /api/v1/refresh` `{"screen":"content"\|"diagnostics"\|"test-pattern"}` | Queue a local redraw |
| `POST /api/v1/identify`, `/restart`, `/leave` | Beep and flash, restart, leave maintenance |
| `POST /api/v1/ota` `{"url":"http://…"}` | Development update over plain HTTP |

A new OTA image boots into maintenance. It confirms itself after 8 s only when HTTP is listening and the panel driver
initialized. Otherwise it marks itself invalid and the bootloader restores the previous slot. The sign does not leave
maintenance before that decision.

## Hardware checks

Ask for each step only after the board and backup are confirmed. Record results separately from these assumptions.

1. **Boot.** USB enumerates as a CH340 bridge (`1a86:7523`, `ttyUSB`). The UART0 console at 115200 baud shows the
   IDF version, 32 MiB flash, 8 MiB PSRAM, the slot and `start power-on`.
2. **Panel.** In maintenance send `test-pattern`. Check that BUSY asserts and the refresh takes 15–30 s, and that the
   bars read white, black, red, yellow, blue, green left to right. TL, TR, BL and BR must sit in the matching corners
   with UP at the top. If BUSY never asserts, flip `BUSY_WHEN_LOW` in `src/device/epd.rs`. If colours are swapped,
   fix `CONTROLLER_CODE`. If the image is rotated, report it. Do not patch it in the renderer.
3. **Durability.** Upload a frame, power-cycle and check that it redraws once. Interrupt an upload and pull power
   during a slot write. The old frame must survive. Corrupt one slot with `espflash write-bin`. The invalid-image
   screen must appear and a resend must recover.
4. **Wake.** Check that timer and button wakes report `timer` and `button`. A timer wake must not redraw before
   `maintenance_refresh_s`, even after a failed refresh. A short development check-in must not cycle the panel. Test each gesture, including a press shorter
   than the boot time.
5. **Power.** Measure sleep current, a no-change wake, maintenance and one refresh separately, on battery and USB.
6. **Update.** Test OTA to a release image, then a `rollback` image that must return to the previous slot.
