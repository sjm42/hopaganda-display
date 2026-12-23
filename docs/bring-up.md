# Bring-up and development use

**1.0.0.** What has been seen on one board is recorded under
[observed on hardware](hardware-e1002.md#observed-on-hardware). Every other item in [hardware checks](#hardware-checks)
is open until it is recorded with a board revision, firmware commit and observation.

## Build

The build needs the espup `esp` toolchain, `ldproxy`, `espflash` 4.x, and sibling `hopaganda-proto` and
`hopaganda-render` checkouts. `rust-toolchain.toml` and `.cargo/config.toml` select the toolchain and the
`xtensa-esp32s3-espidf` target, so plain `cargo build` builds the firmware. Embuild downloads ESP-IDF v6.1.1 into
`.embuild/` on first use. `cargo build --release` builds the size-optimized image, which needs about 1.8 MB of a
6 MiB application slot.

libc 0.2.192 drops `flock` for ESP-IDF, which `esp-idf-sys` needs, so the lockfile keeps libc 0.2.191. After
`cargo update`, run `cargo update -p libc --precise 0.2.191` until a later libc or `esp-idf-sys` fixes it.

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
./make_ota_image            # writes firmware-disp.bin and firmware-disp.hgfw in the checkout (Git ignores both)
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
`http://10.42.42.1/` there. The panel shows two QR codes: **Join** logs a phone into the setup network, **Open**
opens the page. On a saved network it shows the sign's address and one **Open** code. On the setup network an
untokened sign accepts administration, so set an admin token before adding networks. Elsewhere every endpoint
except `GET /api/v1/status` needs the token. Leave with the **left** button, the web page, or after the idle
timeout (15 minutes by default). The panel then returns to the stored image if
maintenance replaced it. The development setting **Stay in maintenance** keeps the sign awake and serving.
After a restart it still draws the best image once before entering maintenance.

A sign with Wi-Fi but no relay stays in maintenance instead of sleeping: one being deployed, set up through the
setup network before pairing, or one its relay just removed. On USB power it stays indefinitely. On battery it goes
to sleep once the battery falls below 3.5 V, then wakes only on a button, never on a timer. A reset gesture works
throughout.

### Settings from the relay

Each setting on the **Settings** tab is marked **local**, **from relay** or **default**. A paired sign takes the
relay's display defaults at its next check-in and its name there as hostname. With a standalone relay, local values win. Saving
keeps as local only the values that differ from what they would follow, so a value typed to match the relay keeps
following it. ↺ beside a local setting makes it follow again, **Use relay** makes every setting follow, and
**Revert** discards unsaved edits. The Wi-Fi list is one setting: changing any network makes the whole list local.
Wi-Fi and hostname changes apply at the next maintenance session. The BLE record, local settings API and DHCP
hostname use the shared rule. Names can use up to 31 ASCII letters, digits, hyphens, underscores and interior
single dots. An empty name uses the device default. ESP-IDF 6.1.1 passes dots and underscores through to DHCP.
A dot makes the name a domain name. Underscores are outside DNS hostname syntax, and some DHCP servers may
ignore or reject such names. A paired sign in maintenance on station Wi-Fi
tells its relay its address, and the relay's display list links to this page until the sign leaves. **Enter
maintenance** on the relay sends a sign into maintenance after its next check-in: press green on it to check in at
once, and it shows the access screen. The overview shows the sign's name on the relay, if it has one, then its ID. Removal from the relay keeps the relay's values,
so the sign stays reachable on the same network with the same admin token. The admin token is stored as a salted
hash; a record from older firmware keeps its plain token until a new one is set.

With a managed relay, the sign announces BLE features 64 and 128. Each authenticated check-in with managed
flag 4 drops all local values, including Wi-Fi and any local admin token, and the next `Hello` reports an empty
local-field mask. The **Settings** tab is read-only and directs you to the relay's administrator. The lock
survives missed check-ins and reboots. A valid greeting from the paired relay without the flag unlocks the
page, and new local values can override inherited ones again. Removal also clears the lock and keeps the
inherited record. Green still makes an ordinary BLE check-in.

The page header shows two badges. The maintenance badge shows the time left before the idle timeout, or a stay-awake,
update or leaving state. It turns to **Offline** when the sign stops answering. The access badge shows **Admin** only
when the sign accepts the entered token, and **Admin · no token set** on an open setup network. A rejected token is
cleared. Without admin access the page shows only the overview cards and the relay pairing; the other tabs, the
panel buttons, check-in and events appear once the token is accepted. Status and event polling do not count as
activity, so an open page does not hold the sign awake.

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
| Green short | Asleep | Paired: check in with the relay, one signal on success, two on failure, no redraw. Unpaired: enroll. |
| Green ≥ 1.5 s | Asleep | Full redraw of the best image |
| Middle | Asleep or maintenance | Diagnostics screen |
| Left | Asleep | Redraw the best image. In maintenance, leave. |
| Left + middle ≥ 3 s | Any wake | Maintenance with Wi-Fi |
| Left + middle ≥ 10 s, then green within 8 s | Any wake | Factory reset, including the relay bond. Three beeps, then restart to the identification screen. |
| Left | During enrollment | Cancel enrollment |
| Green short | Maintenance | One beep. Leave maintenance once any update trial is confirmed, then pair or check in as when asleep. |

## Relay link

The display is the BLE central of the [link contract](https://github.com/sjm42/hopaganda-proto/blob/master/docs/link.md).
The radio starts only on wakes that use it.

- **Enrollment.** Only an unpaired display enrolls, after a green press or a genuine power-up, never on a reset or timer.
  It draws a fresh six-digit code and shows `CODE 123 456`, then scans up to five minutes for a relay whose enrollment
  window is open. Type the code in the relay's **Displays** tab. After three failed pairings the display draws a new code.
  On success one signal sounds and the identification screen reads *Paired with relay …*; otherwise two signals and
  *Not paired*. Left cancels between scans.
- **Check-in.** A paired display checks in on every timer wake, a power-up or reset redraw and a green press. It scans up
  to 10 s for its relay's address, encrypts with the stored bond, sends `Hello` and disconnects before any refresh.
  A missing relay or failed encryption changes nothing. `Removed` from the bound relay deletes the bond, the binding
  and the stored frame, and redraws the unpaired screen. Diagnostics show the relay and the last link result.
- **Content.** After `Welcome`, and right after enrollment, the display asks with `Sync`. A new frame is fetched in
  480-byte chunks, verified and stored like an upload, acknowledged with `Stored`, and refreshed after the link closes.
  The same pixels at a new revision only update the revision. A failed transfer keeps the old frame.
- **Check in now** on the web page's Relay panel runs a check-in from maintenance, as green does. Maintenance also
  checks in by itself at the configured interval (`checkin_usb_s` or `checkin_battery_s`), except during an update.
  Check-ins do not count as activity for the idle timeout, and new content refreshes the panel as after a wake.
- **Moving a display** to another relay needs a factory reset first.

## API

All requests need `X-Hopaganda: 1`. Administrative requests also need `Authorization: Bearer <token>`.

| Method and path | Purpose |
|---|---|
| `GET /api/v1/status` | Public summary and metrics; `admin` says if the token works |
| `GET /api/v1/events` | Recent events, uptime-stamped |
| `GET`, `PUT /api/v1/settings` | Settings in effect without secrets, with `sources` (`local`, `relay` or `default` per field), `relay_settings` and `managed`. A `PUT` field set to `null` follows again. Other values become local unless equal to what they follow. Omitted passwords keep the saved value for that SSID. Managed writes return 409. |
| `POST /api/v1/settings/inherit` `{"fields":["sounds"]}` | These settings follow the relay or the defaults again. Use an empty body for all fields. Returns 409 while managed. |
| `GET /api/v1/frame` | Stored frame metadata |
| `GET /api/v1/frame/data` | The stored zlib stream |
| `PUT /api/v1/frame?format=3&width=800&height=480[&fingerprint=…][&revision=…]` | Store and show a frame, up to 256 KiB |
| `PUT /api/v1/panel` `{"model":"E1002"}` | Say that the panel is an E1002's, if the console says `UnknownPanel` |
| `POST /api/v1/refresh` `{"screen":"content"\|"diagnostics"\|"test-pattern"}` | Queue a local redraw |
| `POST /api/v1/identify`, `/restart`, `/leave` | Beep and flash, restart, leave maintenance |
| `POST /api/v1/checkin` | Check in with the bound relay and fetch new content; 404 when unpaired |
| `POST /api/v1/ota` `{"url":"http://…"}` | Development update over plain HTTP |

A new OTA image boots into maintenance. It confirms itself after 8 s only when HTTP is listening and the panel driver
initialized. Otherwise it marks itself invalid and the bootloader restores the previous slot. The sign does not leave
maintenance before that decision.

An image from the relay ([display firmware](https://github.com/sjm42/hopaganda-proto/blob/master/development/display-ota.md))
instead restarts without a redraw and checks in, up to three times. Reaching the relay with the panel driver up confirms
it; otherwise it rolls back and the display refuses that package from then on. A confirmed image checks in again to
take relay settings and the managed lock. For a deliberate downgrade to firmware without the managed flag, first
have the relay send an unlocked greeting so the older firmware can read the stored state.
To try it, run `./make_ota_image`,
serve `firmware-disp.hgfw` and set its URL on the relay's Displays tab with *Update displays to this firmware*
ticked. A display takes only a newer version, unless *Force* is ticked too: then it takes any build other than the one
it runs, so development builds and `rollback` packages need no version bump. The boot line and the relay's visit line
show the build (`build e17702dd`), so you can tell which image runs.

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
4. **Wake.** Check that timer and button wakes report `timer` and `button`. A timer wake must not redraw before the
   next daily refresh at `refresh_hour`, even after a failed refresh. A short development check-in must not cycle the
   panel. Test each gesture, including a press shorter than the boot time.
5. **Pairing.** Enroll with the code; check the relay lists the display and the display shows *Paired*. Try a wrong code three
   times. Restart each end and check in with green. Remove the display on the relay and check it unpairs at the next
   check-in. Force-forget another and check the display reports *relay does not know this display*. Enroll two displays. Check
   in with relay Wi-Fi busy. Record the check-in time from the console.
6. **Power.** Measure sleep current, a check-in wake, a no-change wake, maintenance and one refresh separately, on battery and USB.
   Compare the console's `Battery:` reading with a meter at the battery connector; on USB it reads near full. The
   same line names the charger's state: plug and unplug USB and check `charging`, `charged` and `on battery`, and the
   `+` or `=` after the percentage on the status line. On battery below 3.70 V the display must skip firmware. Check
   that the status line shows battery, ID, revision and the local time of the last new content, also on the
   diagnostics and maintenance screens whatever the setting, and that the panel
   redraws once at `refresh_hour` local time and not again until the next day.
7. **Update.** Test OTA to a release image, then a `rollback` image that must return to the previous slot. Repeat
   through the relay: record the transfer rate from both consoles, cut a transfer by walking away, and check that a
   refused `rollback` package is not offered again.
