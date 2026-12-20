// SPDX-License-Identifier: MIT
//! Maintenance Wi-Fi: saved WPA2-Personal networks in priority order, else a protected setup access point.
//! It runs only during maintenance; ordinary operation keeps the radio off. While joined, SNTP keeps the clock set.
use super::*;
use esp_idf_svc::{
    eventloop::EspSystemEventLoop,
    hal::modem::Modem,
    handle::RawHandle,
    ipv4,
    netif::{EspNetif, NetifConfiguration},
    sntp::{EspSntp, SntpConf},
    wifi::{AccessPointConfiguration, AuthMethod, ClientConfiguration, Configuration, EspWifi, WifiDriver},
};
use std::{
    ffi::CString,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};

const AP_PASSWORD_LEN: usize = 8;
const JOIN_TIMEOUT_S: u64 = 20;

pub(super) fn start(modem: Modem<'static>, d: Arc<Device>) -> anyhow::Result<thread::JoinHandle<()>> {
    let driver = WifiDriver::new(modem, EspSystemEventLoop::take()?, None)?;
    let ap = EspNetif::new_with_conf(&NetifConfiguration {
        ip_configuration: Some(ipv4::Configuration::Router(ipv4::RouterConfiguration {
            subnet: ipv4::Subnet {
                gateway: Ipv4Addr::new(10, 42, 42, 1),
                mask: ipv4::Mask(24),
            },
            dhcp_enabled: true,
            dns: None,
            secondary_dns: None,
        })),
        ..NetifConfiguration::wifi_default_router()
    })?;
    let (profiles, mut host) = d.with(|r| (r.settings().profiles.clone(), r.settings().hostname.clone()));
    if host.is_empty() {
        host = format!("hg-display-{}", &d.id[6..]);
    }
    anyhow::ensure!(
        hopaganda_proto::settings::valid_hostname(&host),
        "invalid DHCP hostname"
    );
    let station = EspNetif::new_with_conf(&NetifConfiguration {
        ip_configuration: Some(ipv4::Configuration::Client(ipv4::ClientConfiguration::DHCP(
            ipv4::DHCPClientSettings::default(),
        ))),
        ..NetifConfiguration::wifi_default_client()
    })?;
    // The Rust DHCP settings wrapper limits names to 30 bytes. ESP-IDF accepts all 31 bytes allowed by the protocol.
    let host = CString::new(host)?;
    // The station handle is live and ESP-IDF copies the string before returning.
    sys::esp!(unsafe { sys::esp_netif_set_hostname(station.handle(), host.as_ptr()) })?;
    let mut wifi = EspWifi::wrap_all(driver, station, ap)?;
    // Bring the radio up briefly with no network to join, only for entropy.
    let idle = ClientConfiguration {
        auth_method: AuthMethod::None,
        ..Default::default()
    };
    wifi.set_configuration(&Configuration::Client(idle))?;
    wifi.start()?;
    // Generate the per-session password while radio entropy is available.
    let alphabet = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let password: String = (0..AP_PASSWORD_LEN)
        .map(|_| alphabet[(unsafe { sys::esp_random() } % 32) as usize] as char)
        .collect();
    let name = format!("Hopaganda-D-{}", &d.id[6..]);
    let setup = Configuration::AccessPoint(AccessPointConfiguration {
        ssid: name.as_str().try_into().map_err(|_| anyhow::anyhow!("AP name"))?,
        password: password
            .as_str()
            .try_into()
            .map_err(|_| anyhow::anyhow!("AP password"))?,
        auth_method: AuthMethod::WPA2Personal,
        max_connections: 2,
        channel: 1,
        ..Default::default()
    });
    let _ = d.status.ap.set((name, password));
    wifi.stop()?;
    Ok(thread::Builder::new()
        .name("wifi".into())
        .stack_size(16384)
        .spawn(move || run(wifi, setup, &profiles, &d))?)
}

fn run(mut wifi: EspWifi<'_>, setup: Configuration, profiles: &[settings::Profile], d: &Device) {
    networks(&mut wifi, setup, profiles, d);
    // The driver's own shutdown lines are below the console's level.
    println!("Wi-Fi: off");
}

fn networks(wifi: &mut EspWifi<'_>, setup: Configuration, profiles: &[settings::Profile], d: &Device) {
    let s = &d.status;
    // Try each saved network once; fall back to the setup AP if none joins.
    for profile in profiles {
        if s.stop.load(Relaxed) {
            break;
        }
        if join(wifi, profile, d) {
            let _ = wifi.disconnect();
            let _ = wifi.stop();
            set_address(s, None);
            s.connected.store(false, Relaxed);
            if s.stop.load(Relaxed) {
                return;
            }
        }
    }
    if s.stop.load(Relaxed) {
        let _ = wifi.stop();
        return;
    }
    if wifi.set_configuration(&setup).and_then(|_| wifi.start()).is_ok() {
        s.setup_ap.store(true, Relaxed);
        set_address(s, Some(IpAddr::V4(Ipv4Addr::new(10, 42, 42, 1))));
        s.network_ready.store(true, Relaxed);
        d.print_setup();
        while !s.stop.load(Relaxed) {
            wait(300);
        }
        s.setup_ap.store(false, Relaxed);
    } else {
        eprintln!("Wi-Fi: setup network unavailable");
        s.network_failed.store(true, Relaxed);
    }
    let _ = wifi.stop();
}

/// Stay on a network while it holds. Returns true if it connected at all.
fn join(wifi: &mut EspWifi<'_>, p: &settings::Profile, d: &Device) -> bool {
    let s = &d.status;
    let config = ClientConfiguration {
        ssid: match p.ssid.as_str().try_into() {
            Ok(ssid) => ssid,
            Err(_) => return false,
        },
        password: match p.password.as_str().try_into() {
            Ok(password) => password,
            Err(_) => return false,
        },
        auth_method: AuthMethod::WPA2Personal,
        ..Default::default()
    };
    if wifi
        .set_configuration(&Configuration::Client(config))
        .and_then(|_| wifi.start())
        .and_then(|_| wifi.connect())
        .is_err()
    {
        println!("Wi-Fi: cannot start joining {}", p.ssid);
        let _ = wifi.stop();
        return false;
    }
    let start = seconds();
    let mut joined = false;
    let mut clock = None;
    // The address last printed, so a new lease or a lost one shows once.
    let mut shown = None;
    while !s.stop.load(Relaxed) && (joined || seconds() - start < JOIN_TIMEOUT_S) {
        if wifi.driver().is_sta_connected().unwrap_or(false) {
            if !joined {
                joined = true;
                unsafe { sys::esp_netif_create_ip6_linklocal(wifi.sta_netif().handle()) };
                if let Ok(mut ssid) = s.ssid.lock() {
                    ssid.clone_from(&p.ssid);
                }
            }
            if let Ok(ap) = wifi.get_ap_info() {
                s.rssi.store(ap.signal_strength.into(), Relaxed);
            }
            let address = address(wifi.sta_netif());
            if address != shown {
                match address {
                    Some(ip) => println!("Wi-Fi: joined {} as {ip}, {} dBm", p.ssid, s.rssi.load(Relaxed)),
                    None => println!("Wi-Fi: {} lost its address", p.ssid),
                }
                shown = address;
            }
            set_address(s, address);
            s.connected.store(address.is_some(), Relaxed);
            if address.is_some() {
                s.network_ready.store(true, Relaxed);
                if clock.is_none() {
                    // Start once DNS and routing are available. The service retries in the background and stops
                    // when it is dropped with this network.
                    rebase_clock();
                    match EspSntp::new_with_callback(&SntpConf::default(), |_| ntp_set_clock()) {
                        Ok(sntp) => clock = Some(sntp),
                        Err(error) => eprintln!("Clock: could not start SNTP: {error}"),
                    }
                }
            }
        } else if joined {
            println!("Wi-Fi: lost {}", p.ssid);
            break;
        }
        wait(300);
    }
    if !joined && !s.stop.load(Relaxed) {
        println!("Wi-Fi: {} not joined in {JOIN_TIMEOUT_S} s", p.ssid);
    }
    joined
}

fn set_address(s: &Status, address: Option<IpAddr>) {
    if let Ok(mut ip) = s.address.lock() {
        *ip = address;
    }
}

fn address(station: &EspNetif) -> Option<IpAddr> {
    if let Ok(info) = station.get_ip_info()
        && !info.ip.is_unspecified()
    {
        return Some(info.ip.into());
    }
    let mut ip = sys::esp_ip6_addr_t::default();
    if unsafe { sys::esp_netif_get_ip6_global(station.handle(), &mut ip) } != sys::ESP_OK {
        return None;
    }
    let mut bytes = [0; 16];
    for (out, word) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(ip.addr) {
        *out = word.to_ne_bytes();
    }
    Some(Ipv6Addr::from(bytes).into())
}
