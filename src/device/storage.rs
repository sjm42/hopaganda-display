// SPDX-License-Identifier: MIT
//! The display record in its own NVS partition, the reset marker in system NVS, and the raw frame partition.
use super::*;
use esp_idf_svc::{
    handle::RawHandle,
    nvs::{EspCustomNvs, EspCustomNvsPartition, EspDefaultNvs, EspDefaultNvsPartition},
};

const PANEL: &str = "panel";
const E1002: u8 = 1;

pub(super) struct Nvs(Option<EspCustomNvs>);

impl Store for Nvs {
    fn replace(&mut self, data: &[u8]) -> Result<()> {
        // EspCustomNvs::set_blob first erases the live key. IDF's own replacement keeps the previous record on
        // write failure.
        let handle = self.0.as_ref().ok_or(Error::Storage)?.handle();
        if data.len() > MAX_ARCHIVE {
            return Err(Error::TooLarge);
        }
        unsafe {
            check(sys::nvs_set_blob(
                handle,
                c"record".as_ptr(),
                data.as_ptr().cast(),
                data.len(),
            ))?;
            check(sys::nvs_commit(handle))
        }
    }

    fn salt(&mut self) -> [u8; 16] {
        let mut salt = [0; 16];
        unsafe { sys::esp_fill_random(salt.as_mut_ptr().cast(), salt.len()) };
        salt
    }
}

fn check(code: i32) -> Result<()> {
    (code == sys::ESP_OK).then_some(()).ok_or(Error::Storage)
}

pub(super) fn maintenance() -> Result<EspDefaultNvs> {
    let partition = EspDefaultNvsPartition::take_with(false).map_err(|_| Error::Storage)?;
    EspDefaultNvs::new(partition, "maintenance", true).map_err(|_| Error::Storage)
}

/// Whether the panel is known to be an E1002's. Kept outside the record, which older firmware must be able to read, and
/// through a factory reset, which does not change the panel.
pub(super) fn panel_known(maintenance: Option<&EspDefaultNvs>) -> bool {
    maintenance.is_some_and(|n| n.get_u8(PANEL).ok().flatten() == Some(E1002))
}

pub(super) fn set_panel_known(maintenance: Option<&EspDefaultNvs>) {
    if maintenance.is_none_or(|n| n.set_u8(PANEL, E1002).is_err()) {
        eprintln!("Panel: cannot store its kind; asking again next time");
    }
}

/// Erase the display record and frame metadata. The marker makes an interrupted reset complete at next boot.
pub(super) fn factory_reset(maintenance: &mut EspDefaultNvs) -> Result<()> {
    maintenance.set_u8("reset", 1).map_err(|_| Error::Storage)?;
    finish_reset(maintenance)
}

fn finish_reset(maintenance: &mut EspDefaultNvs) -> Result<()> {
    check(unsafe { sys::nvs_flash_erase_partition(c"display".as_ptr()) })?;
    Partition::find()?.erase_all()?;
    forget_bonds()?;
    maintenance.remove("reset").map_err(|_| Error::Storage)?;
    Ok(())
}

/// Erase NimBLE's bond store in system NVS. Runs before the BLE stack starts.
fn forget_bonds() -> Result<()> {
    let mut handle = 0;
    check(unsafe { sys::nvs_open(c"nimble_bond".as_ptr(), sys::nvs_open_mode_t_NVS_READWRITE, &mut handle) })?;
    let result = unsafe { check(sys::nvs_erase_all(handle)).and_then(|()| check(sys::nvs_commit(handle))) };
    unsafe { sys::nvs_close(handle) };
    result
}

/// Open the display state. `Err` means the record is unreadable; the caller runs with defaults and never
/// overwrites it unprompted.
pub(super) fn load(id: DeviceId, maintenance: &mut EspDefaultNvs) -> Result<Display<Nvs, Partition>> {
    if maintenance.get_u8("reset").map_err(|_| Error::Storage)?.unwrap_or(0) != 0 {
        finish_reset(maintenance)?;
    }
    // Check first because EspCustomNvsPartition auto-erases unsupported NVS formats.
    check(unsafe { sys::nvs_flash_init_partition(c"display".as_ptr()) })?;
    let partition = EspCustomNvsPartition::take("display").map_err(|_| Error::Storage)?;
    let nvs = EspCustomNvs::new(partition, "display", true).map_err(|_| Error::Storage)?;
    let mut bytes = Vec::new();
    let record = match nvs.blob_len("record").map_err(|_| Error::Storage)? {
        None => None,
        Some(size @ 1..=MAX_ARCHIVE) => {
            bytes.resize(size, 0);
            Some(
                nvs.get_blob("record", &mut bytes)
                    .map_err(|_| Error::Storage)?
                    .ok_or(Error::Integrity)?,
            )
        }
        Some(_) => return Err(Error::Integrity),
    };
    Display::open(id, Nvs(Some(nvs)), Partition::find()?, record)
}

/// Defaults with no writable record, after storage failure.
pub(super) fn restricted(id: DeviceId) -> Result<Display<Nvs, Partition>> {
    Display::open(id, Nvs(None), Partition::find()?, None)
}

/// The raw `frames` data partition holding two slots of `SLOT_BYTES`.
pub(super) struct Partition(*const sys::esp_partition_t);

// The partition table entry is static, read-only memory owned by ESP-IDF.
unsafe impl Send for Partition {}

const SECTOR: usize = 4096;
// Flash writes go through an internal-RAM bounce buffer so PSRAM sources never meet a disabled cache.
const CHUNK: usize = 1024;

impl Partition {
    fn find() -> Result<Self> {
        let p = unsafe {
            sys::esp_partition_find_first(
                sys::esp_partition_type_t_ESP_PARTITION_TYPE_DATA,
                sys::esp_partition_subtype_t_ESP_PARTITION_SUBTYPE_DATA_UNDEFINED,
                c"frames".as_ptr(),
            )
        };
        if p.is_null() || unsafe { (*p).size } < 2 * SLOT_BYTES as u32 {
            return Err(Error::Storage);
        }
        Ok(Self(p))
    }

    fn erase_all(&self) -> Result<()> {
        check(unsafe { sys::esp_partition_erase_range(self.0, 0, 2 * SLOT_BYTES) })
    }
}

impl Slots for Partition {
    fn write(&mut self, slot: u8, data: &[u8]) -> Result<()> {
        if slot > 1 || data.len() > SLOT_BYTES {
            return Err(Error::TooLarge);
        }
        let base = usize::from(slot) * SLOT_BYTES;
        check(unsafe { sys::esp_partition_erase_range(self.0, base, data.len().div_ceil(SECTOR) * SECTOR) })?;
        let mut buffer = [0u8; CHUNK];
        for (i, chunk) in data.chunks(CHUNK).enumerate() {
            buffer[..chunk.len()].copy_from_slice(chunk);
            check(unsafe { sys::esp_partition_write(self.0, base + i * CHUNK, buffer.as_ptr().cast(), chunk.len()) })?;
        }
        Ok(())
    }

    fn read(&self, slot: u8, len: usize) -> Result<Vec<u8>> {
        if slot > 1 || len > SLOT_BYTES {
            return Err(Error::TooLarge);
        }
        let base = usize::from(slot) * SLOT_BYTES;
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|_| Error::Storage)?;
        let mut buffer = [0u8; CHUNK];
        let mut offset = 0;
        while offset < len {
            let n = CHUNK.min(len - offset);
            check(unsafe { sys::esp_partition_read(self.0, base + offset, buffer.as_mut_ptr().cast(), n) })?;
            out.extend_from_slice(&buffer[..n]);
            offset += n;
        }
        Ok(out)
    }
}
