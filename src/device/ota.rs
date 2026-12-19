// SPDX-License-Identifier: MIT
use super::*;
use esp_idf_svc::{
    handle::RawHandle,
    http::client::{Configuration, EspHttpConnection, FollowRedirectsPolicy, Method},
    ota::EspFirmwareInfoLoad,
};

pub(super) fn start(d: Arc<Device>, url: String) -> bool {
    if d.status.pending.load(Relaxed) || d.status.ota.swap(1, Relaxed) == 1 {
        return false;
    }
    let task = d.clone();
    if thread::Builder::new()
        .name("ota".into())
        .stack_size(24576)
        .spawn(move || {
            println!("OTA: fetching {url}");
            match download(&url) {
                Ok(()) => {
                    println!("OTA: image verified and activated; restarting into it");
                    esp_idf_svc::hal::reset::restart()
                }
                Err(e) => eprintln!("OTA: update rejected or interrupted: {e:#}"),
            }
            task.status.ota.store(-1, Relaxed);
        })
        .is_err()
    {
        d.status.ota.store(-1, Relaxed);
        return false;
    }
    true
}

/// Flash block erased in one operation when a write covers it whole and aligned.
const ERASE_BLOCK: usize = 64 * 1024;

fn download(url: &str) -> anyhow::Result<()> {
    let mut http = EspHttpConnection::new(&Configuration {
        timeout: Some(Duration::from_secs(10)),
        follow_redirects_policy: FollowRedirectsPolicy::FollowNone,
        ..Default::default()
    })?;
    http.initiate_request(Method::Get, url, &[])?;
    http.initiate_response()?;
    anyhow::ensure!(http.status() == 200, "Update unavailable");
    let length = http.header("Content-Length").map(str::parse::<usize>).transpose()?;
    #[repr(align(4))]
    struct Buffer([u8; 4096]);
    let mut buffer = Box::new(Buffer([0; 4096]));
    let mut used = 0;
    let mut file_size = 0;
    loop {
        let count = http.read(&mut buffer.0[used..])?;
        anyhow::ensure!(count > 0, "Missing descriptor");
        used += count;
        if let Some(info) = EspFirmwareInfoLoad.fetch_native(&buffer.0[..used]) {
            let name = info.app_desc.project_name;
            let version = info.app_desc.version;
            let name = std::ffi::CStr::from_bytes_until_nul(&name)?.to_str()?;
            let version = std::ffi::CStr::from_bytes_until_nul(&version)?.to_str()?;
            anyhow::ensure!(
                name == env!("CARGO_PKG_NAME") && ota_allowed(VERSION, version),
                "Incompatible firmware: {name} {version} cannot replace {} {VERSION}",
                env!("CARGO_PKG_NAME")
            );
            println!("OTA: {name} {VERSION} -> {version}");
            break;
        }
    }
    println!(
        "OTA: {} bytes announced, image accepted",
        length.map_or("unknown".into(), |l| l.to_string())
    );
    let began = millis();
    let (mut writing, mut reported) = (0, 0);
    let mut ota = EspOta::new()?;
    // Erase as the image arrives: erasing the whole 6 MiB slot up front stalls the download for over a minute. ESP-IDF
    // erases exactly the sectors each write covers, so writes of whole aligned 64 KiB blocks get fast block erases
    // instead of sixteen sector erases each. The staging buffer lives in PSRAM.
    let mut update = ota.initiate_update_with_known_size(sys::OTA_WITH_SEQUENTIAL_WRITES as usize)?;
    let mut staged = Vec::new();
    staged.try_reserve_exact(ERASE_BLOCK + buffer.0.len())?;
    staged.extend_from_slice(&buffer.0[..used]);
    loop {
        let count = http.read(&mut buffer.0).map_err(|e| {
            anyhow::anyhow!(
                "read after {} bytes, {} ms: {e}",
                file_size + staged.len(),
                millis() - began
            )
        })?;
        staged.extend_from_slice(&buffer.0[..count]);
        while staged.len() >= ERASE_BLOCK || count == 0 && !staged.is_empty() {
            let block = staged.len().min(ERASE_BLOCK);
            let write = millis();
            update.write(&staged[..block])?;
            writing += millis() - write;
            file_size += block;
            staged.drain(..block);
        }
        if file_size - reported >= 256 * 1024 {
            reported = file_size;
            let internal = unsafe { sys::heap_caps_get_minimum_free_size(sys::MALLOC_CAP_INTERNAL) };
            println!(
                "OTA: {file_size} bytes in {} ms, {writing} ms writing flash, internal RAM low {internal}",
                millis() - began
            );
        }
        if count == 0 {
            break;
        }
    }
    println!(
        "OTA: {file_size} bytes in {} ms, {writing} ms writing flash",
        millis() - began
    );
    anyhow::ensure!(
        length.is_none_or(|len| len == file_size)
            && unsafe { sys::esp_http_client_is_complete_data_received(http.handle()) },
        "Truncated image"
    );
    update.finish()?.activate()?;
    Ok(())
}

/// Pause before asking again after a busy answer or a failed reconnect.
const RETRY_MS: u64 = 3_000;

/// Install a firmware package from the relay over an open link: fetch it chunk by chunk, write each inflated 64 KiB
/// block to the update slot and activate the image once both digests match. Dropping an unfinished update aborts it.
/// When the link drops, `reconnect` opens a new one to the same relay and the transfer resumes where it stopped; a busy
/// relay is asked again after a pause. Both go on until [`link::FIRMWARE_RESUME_S`] pass without a new chunk.
pub(super) fn over_link(
    link: &mut ble::Link,
    offer: &hopaganda_proto::link::FirmwareOffer<'_>,
    feed: &dyn Fn(),
    reconnect: &mut dyn FnMut() -> anyhow::Result<ble::Link>,
) -> anyhow::Result<()> {
    use hopaganda_proto::link::{FIRMWARE_RESUME_S, Reject, Request, Response, decode_response, encode_request};
    link.fast();
    let began = millis();
    let mut transfer = crate::link::FirmwareTransfer::new(offer);
    let mut ota = EspOta::new()?;
    // Sequential writes erase only what they cover, so starting before the first block erases nothing.
    let mut update = ota.initiate_update_with_known_size(sys::OTA_WITH_SEQUENTIAL_WRITES as usize)?;
    let (mut written, mut writing, mut reported, mut reconnects) = (0usize, 0, 0, 0u32);
    let mut progress = millis();
    // A dropped link that could not be reopened yet: the next round reconnects before asking.
    let mut linked = true;
    let rate = |bytes: u32| f64::from(bytes) / (millis() - began).max(1) as f64;
    while let Some(offset) = transfer.next_offset() {
        let stalled = (millis() - progress) / 1000;
        if stalled >= FIRMWARE_RESUME_S {
            anyhow::bail!("no progress for {stalled} s at byte {offset}");
        }
        feed();
        if !linked {
            reconnects += 1;
            match reconnect() {
                Ok(fresh) => {
                    println!("Firmware: reconnected (reconnect {reconnects}); resuming at byte {offset}");
                    *link = fresh;
                    link.fast();
                    linked = true;
                }
                Err(e) => {
                    println!("Firmware: reconnect {reconnects} failed: {e:#}");
                    wait(RETRY_MS);
                    continue;
                }
            }
        }
        let request = encode_request(&Request::FirmwareFetch {
            digest: offer.digest,
            offset,
        })?;
        let answer = match link.request(&request) {
            Ok(answer) => answer,
            Err(failure) => {
                println!("Firmware: {} at byte {offset}; reconnecting to resume", failure.text());
                link.close();
                linked = false;
                continue;
            }
        };
        let (at, data) = match decode_response(&answer) {
            Ok(Response::Chunk { offset, data }) => (offset, data),
            Ok(Response::Rejected(Reject::Busy)) => {
                println!(
                    "Firmware: relay busy at byte {offset}; asking again in {} s",
                    RETRY_MS / 1000
                );
                wait(RETRY_MS);
                continue;
            }
            other => anyhow::bail!("relay answered {other:?} at byte {offset}"),
        };
        progress = millis();
        for block in transfer.push(at, data).map_err(|e| anyhow::anyhow!("{e}"))? {
            if written == 0 {
                check_image(&block, offer.version, offer.build)?;
            }
            let write = millis();
            update.write(&block)?;
            writing += millis() - write;
            written += block.len();
        }
        let tenths = u64::from(transfer.received()) * 10 / u64::from(offer.bytes.max(1));
        if tenths > reported {
            reported = tenths;
            println!(
                "Firmware: {}%, {} of {} kB in {:.0} s, {:.1} kB/s",
                tenths * 10,
                transfer.received() / 1000,
                offer.bytes / 1000,
                (millis() - began) as f64 / 1000.0,
                rate(transfer.received())
            );
        }
    }
    transfer.finish().map_err(|e| anyhow::anyhow!("{e}"))?;
    update.finish()?.activate()?;
    let resumed = match reconnects {
        0 => String::new(),
        1 => ", 1 reconnect".into(),
        n => format!(", {n} reconnects"),
    };
    println!(
        "Firmware: {} package bytes in {:.1} s ({:.1} kB/s{resumed}), {written}-byte image verified and activated, \
         {writing} ms writing flash",
        offer.bytes,
        (millis() - began) as f64 / 1000.0,
        rate(offer.bytes)
    );
    Ok(())
}

/// The first block must hold this project's application descriptor with the offered version.
fn check_image(block: &[u8], version: &str, build: Option<[u8; 32]>) -> anyhow::Result<()> {
    let info = EspFirmwareInfoLoad
        .fetch_native(block)
        .ok_or_else(|| anyhow::anyhow!("no application descriptor"))?;
    let name = info.app_desc.project_name;
    let found = info.app_desc.version;
    let name = std::ffi::CStr::from_bytes_until_nul(&name)?.to_str()?;
    let found = std::ffi::CStr::from_bytes_until_nul(&found)?.to_str()?;
    anyhow::ensure!(
        name == env!("CARGO_PKG_NAME") && found == version,
        "Incompatible firmware: {name} {found}, offered as {version}"
    );
    anyhow::ensure!(
        build.is_none_or(|b| b == info.app_desc.app_elf_sha256),
        "Firmware build differs from the offer"
    );
    Ok(())
}
