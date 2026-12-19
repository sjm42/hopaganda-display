// SPDX-License-Identifier: MIT
//! BLE central for the relay link. The radio starts only on wakes that need it. Every step is bounded and the main
//! task feeds its watchdog between steps; the panel is never refreshed while a link is open.
use super::*;
use esp_idf_svc::hal::task::block_on;
use esp32_nimble::{
    BLEAddress, BLEAddressType, BLEClient, BLEDevice, BLEScan,
    enums::{AuthReq, SecurityIOCap},
    utilities::BleUuid,
};
use hopaganda_proto::link as proto;

/// How long a check-in looks for its relay.
const FIND_MS: i32 = 10_000;
/// One enrollment scan window. Buttons are read between windows.
const ENROLL_SCAN_MS: i32 = 3_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    /// The radio did not start.
    Radio,
    /// No matching relay advertised in time.
    NotFound,
    Connect,
    /// Encryption, pairing or authentication failed.
    Security,
    /// The service, characteristic, write or read failed.
    Exchange,
}

impl Failure {
    pub(super) fn text(self) -> &'static str {
        match self {
            Failure::Radio => "BLE unavailable",
            Failure::NotFound => "relay not found",
            Failure::Connect => "connection failed",
            Failure::Security => "pairing or encryption failed",
            Failure::Exchange => "exchange failed",
        }
    }
}

type Peer = ([u8; 6], bool);
type Linked<T> = std::result::Result<T, Failure>;

fn uuid(text: &str) -> Linked<BleUuid> {
    BleUuid::from_uuid128_string(text).map_err(|_| Failure::Radio)
}

fn peer(address: BLEAddress) -> Peer {
    (
        address.as_be_bytes(),
        matches!(address.addr_type(), BLEAddressType::Random | BLEAddressType::RandomID),
    )
}

/// Start the stack with this display's security settings. `passkey` is the code shown during enrollment.
pub(super) fn radio(passkey: Option<u32>) -> &'static mut BLEDevice {
    let ble = BLEDevice::take();
    let security = ble.security();
    security.set_auth(AuthReq::all()).set_io_cap(SecurityIOCap::DisplayOnly);
    if let Some(passkey) = passkey {
        security.set_passkey(passkey);
    }
    ble
}

/// The random generator is a true RNG only while the radio runs, so draw codes after `radio`.
pub(super) fn fresh_passkey() -> u32 {
    loop {
        let mut bytes = [0u8; 4];
        unsafe { sys::esp_fill_random(bytes.as_mut_ptr().cast(), bytes.len()) };
        if let Some(code) = link::passkey(u32::from_le_bytes(bytes)) {
            return code;
        }
    }
}

/// Delete every bond. The display holds at most its one relay.
pub(super) fn forget(ble: &BLEDevice) {
    if ble.delete_all_bonds().is_err() {
        eprintln!("BLE: cannot delete bonds");
    }
}

/// An open, encrypted and authenticated link to a relay. Dropping it disconnects.
pub(super) struct Link {
    client: BLEClient,
    pub peer: Peer,
}

impl Link {
    /// One exchange: write a request, read its response.
    pub fn request(&mut self, request: &[u8]) -> Linked<Vec<u8>> {
        block_on(exchange(&mut self.client, request))
    }

    /// Ask for a faster link before a long transfer: 7.5–15 ms intervals, the 2M PHY and long data packets, where
    /// both controllers agree. Best effort: the transfer works without any of them.
    pub fn fast(&mut self) {
        let interval = self.client.update_conn_params(6, 12, 0, 400).is_ok();
        let (mut phy, mut length) = (false, false);
        if let Ok(desc) = self.client.desc() {
            let handle = desc.conn_handle();
            let mask = sys::BLE_GAP_LE_PHY_2M_MASK as u8;
            unsafe {
                phy = sys::ble_gap_set_prefered_le_phy(handle, mask, mask, 0) == 0;
                length = sys::ble_gap_set_data_len(handle, 251, 2120) == 0;
            }
        }
        if !(interval && phy && length) {
            println!("BLE: fast link only in part: interval {interval}, 2M PHY {phy}, long packets {length}");
        }
    }

    /// How strongly this display receives the relay, from the controller's latest packet on the link.
    pub fn rssi(&self) -> Option<i8> {
        self.client.get_rssi().ok().filter(|dbm| proto::RSSI_DBM.contains(dbm))
    }
}

impl Link {
    /// Disconnect if still connected, as dropping does: a link whose exchange failed is closed before a new one opens.
    pub fn close(&mut self) {
        if self.client.connected() {
            let _ = self.client.disconnect();
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.close();
    }
}

/// Connect and secure: restore encryption from the bond, or pair with the code set in `radio`.
fn open(ble: &BLEDevice, address: BLEAddress, feed: &dyn Fn()) -> Linked<Link> {
    let mut client = ble.new_client();
    // 15–30 ms intervals keep chunked transfers short; 4 s supervision.
    client.set_connection_params(12, 24, 0, 400, 16, 16);
    let mut link = Link {
        client,
        peer: peer(address),
    };
    block_on(link.client.connect(&address)).map_err(|_| Failure::Connect)?;
    feed();
    block_on(link.client.secure_connection()).map_err(|_| Failure::Security)?;
    feed();
    let desc = link.client.desc().map_err(|_| Failure::Security)?;
    // Only a link with MITM-protected keys carries the greeting.
    if !(desc.encrypted() && desc.authenticated() && desc.bonded()) {
        return Err(Failure::Security);
    }
    link.peer = peer(desc.id_address());
    Ok(link)
}

async fn exchange(client: &mut BLEClient, request: &[u8]) -> Linked<Vec<u8>> {
    let service = client
        .get_service(uuid(proto::SERVICE_UUID)?)
        .await
        .map_err(|_| Failure::Exchange)?;
    let exchange = service
        .get_characteristic(uuid(proto::EXCHANGE_UUID)?)
        .await
        .map_err(|_| Failure::Exchange)?;
    exchange
        .write_value(request, true)
        .await
        .map_err(|_| Failure::Exchange)?;
    let answer = exchange.read_value().await.map_err(|_| Failure::Exchange)?;
    if answer.len() > proto::MAX_LINK_BYTES {
        return Err(Failure::Exchange);
    }
    Ok(answer)
}

/// Look for the bound relay by its identity address and open a link with the stored bond.
pub(super) fn check_in(binding: &link::Binding, feed: &dyn Fn()) -> Linked<Link> {
    let ble = radio(None);
    let service = uuid(proto::SERVICE_UUID)?;
    let wanted = (binding.address, binding.random);
    let mut scan = BLEScan::new();
    let found = block_on(
        scan.active_scan(false)
            .interval(100)
            .window(99)
            .start(ble, FIND_MS, |device, data| {
                let ours = data.service_data().is_some_and(|s| s.uuid == service);
                (ours && peer(device.addr()) == wanted).then(|| device.addr())
            }),
    )
    .map_err(|_| Failure::Radio)?;
    feed();
    let address = found.ok_or(Failure::NotFound)?;
    open(ble, address, feed)
}

/// One enrollment scan window: the enrolling relay with the strongest signal, if any.
pub(super) fn find_enrolling(ble: &BLEDevice) -> Linked<Option<BLEAddress>> {
    let service = uuid(proto::SERVICE_UUID)?;
    let mut best: Option<(i8, BLEAddress)> = None;
    let mut scan = BLEScan::new();
    block_on(
        scan.active_scan(false)
            .interval(100)
            .window(99)
            .start(ble, ENROLL_SCAN_MS, |device, data| {
                let enrolling = data
                    .service_data()
                    .filter(|s| s.uuid == service)
                    .and_then(|s| proto::parse_advertisement(s.service_data))
                    .unwrap_or(false);
                if enrolling && best.is_none_or(|(rssi, _)| device.rssi() > rssi) {
                    best = Some((device.rssi(), device.addr()));
                }
                None::<()>
            }),
    )
    .map_err(|_| Failure::Radio)?;
    Ok(best.map(|(_, address)| address))
}

/// Pair with an enrolling relay using the code set in `radio`.
pub(super) fn enroll(ble: &BLEDevice, address: BLEAddress, feed: &dyn Fn()) -> Linked<Link> {
    open(ble, address, feed)
}
