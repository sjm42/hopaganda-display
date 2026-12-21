# Power and refresh policy

Three independent decisions govern a wake-up. Is a check-in due? Are the desired pixels different? Is a physical refresh due anyway? A publication, successful check-in or new timestamp alone need not cause a redraw.

| Setting | Initial value to test |
|---|---|
| Power mode | Auto: the USB check-in interval while the charger reports external power, else the battery one. Explicit Battery and USB overrides. |
| Battery check-in | 30 minutes plus bounded jitter |
| USB check-in | 60 seconds, configurable |
| Minimum ordinary redraw interval | 30 minutes, configurable independently |
| Maintenance full refresh | At least daily when sufficiently powered |
| Development check-in | Around 10 seconds, persistent in development mode |
| First content | After pairing without a frame: 30 s, doubling up to the regular interval, until the relay delivers one |

Every setting here, including stay-awake, can come from the relay's display defaults. Local values win with a
standalone relay. Managed check-ins clear those values and the sign keeps the relay's policy through reboots.
[BLE link contract](https://github.com/sjm42/hopaganda-proto/blob/master/docs/link.md#display-settings)

BLE is closed during a panel refresh, which takes many seconds. Right after a refresh that changed what the panel
shows, the display checks in again so the relay hears it at once; reconnecting to a bonded relay is cheap next to the
refresh. Settings taken from the relay are reported on the same link. In maintenance the display also checks in
when its page gets or loses an address, after a settings change, and as it leaves.

A display with Wi-Fi but no relay, being deployed or just removed, stays in maintenance instead of sleeping. On
battery below 3.5 V (read again every few seconds during maintenance, with the radio on, so a little low) it sleeps
and wakes only on a button: with no relay there is nothing to check in for.

Use integer seconds, centrally manageable settings and a separate persistent configuration revision. Keep production defaults common across models until measurements justify differences. Typical publication policy may be as slow as eight hours. Detect actual external power when possible. A fully charged battery can be connected without charging. If detection is unreliable use the explicit profile. Handle a USB transition at the next wake if no convenient hardware event exists.

## Wake decision

1. Distinguish true power-up, reset, panic or brownout recovery from an RTC or button wake after deep sleep. See [ESP-IDF reset reasons](https://docs.espressif.com/projects/esp-idf/en/v6.1/esp32s3/api-reference/system/misc_system_api.html) and [sleep wake sources](https://docs.espressif.com/projects/esp-idf/en/v6.1/esp32s3/api-reference/system/sleep_modes.html).
2. At critically low battery preserve pixels, report if feasible, then sleep longer until power recovers. Avoid an energy-intensive warning redraw. Establish thresholds on hardware.
3. On actual restart with stable power, load local state, briefly attempt a relay update and perform **one** full redraw of the best available image. Do not double-refresh the old and new frames.
4. On ordinary wake, compare fingerprints, respect the minimum interval and accept a manual override. Coalesce pending changes. The daily refresh, at `refresh_hour` local time (03:00 by default), uses local data even without a relay. A check-in does not move it.
5. Use monotonic timing during operation and RTC-relative scheduling over sleep. No timezone database. Schedule jitter prevents simultaneous reconnects.

Seeed [recommends daily refresh and avoiding rapid repeated updates](https://wiki.seeedstudio.com/getting_started_with_reterminal_e1002/). Use the full waveform. No routine extra blank frame. A short development check-in interval does not imply rapid redraws.

## Evidence and telemetry

Log power-up, content change, manual, maintenance or configuration-triggered refresh locally. Report the latest reason, battery mV, external power mode, applied revision and last contact at check-in. Track wakes, attempts, failures, received bytes and redraws economically. Avoid a flash write for every wake.

Measure sleep floor, wake without changes, frame transfer, panel refresh and return to sleep separately. Record supply path, whether USB charging affects the reading, sample rate, timing and integrated charge. Compare stable USB, battery and missing-relay behaviour. Never extrapolate battery life from the panel's static image alone.
