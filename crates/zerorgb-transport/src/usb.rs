//! Real USB bulk/interrupt transport through the `nusb` crate (WinUSB on Windows).
//!
//! Only interfaces bound to WinUSB (or USBCCGP with a WinUSB child) can be claimed; vendor
//! software such as L-Connect installs that binding. WinUSB access is exclusive, so while
//! another program holds the interface `open` fails with `Error::PermissionDenied`.

use std::collections::HashMap;
use std::time::Duration;

use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, Direction, In, Interrupt, Out, TransferError};
use nusb::{Endpoint, ErrorKind, Interface, MaybeFuture};
use parking_lot::Mutex;
use zerorgb_core::transport::{
    UsbBackend, UsbDevice, UsbDeviceInfo, UsbEndpointInfo, UsbInterfaceInfo, UsbTransferKind,
};
use zerorgb_core::{Error, Result};

/// Real devices through the `nusb` crate.
pub struct NusbBackend {
    /// Endpoint lists read from the configuration descriptors, keyed by `(path, device address)`
    /// so a re-plugged device is read again. Reading them costs a hub request per device.
    descriptor_cache: Mutex<HashMap<(String, u8), Vec<UsbInterfaceInfo>>>,
}

impl NusbBackend {
    pub fn new() -> Result<Self> {
        // Fail early (and visibly) when the USB stack cannot be enumerated at all.
        let _ = nusb::list_devices()
            .wait()
            .map_err(|e| map_nusb_error(&e, "enumerate USB devices"))?;
        Ok(Self {
            descriptor_cache: Mutex::new(HashMap::new()),
        })
    }

    fn interfaces_of(&self, dev: &nusb::DeviceInfo, path: &str) -> Vec<UsbInterfaceInfo> {
        let key = (path.to_owned(), dev.device_address());
        if let Some(cached) = self.descriptor_cache.lock().get(&key) {
            return cached.clone();
        }
        let from_descriptors = dev.open().wait().ok().map(|d| {
            let mut out = Vec::new();
            // The active configuration only; `configurations()` lists all of them.
            let active = d
                .active_configuration()
                .ok()
                .map(|c| c.configuration_value());
            for cfg in d.configurations() {
                if active.is_some_and(|a| a != cfg.configuration_value()) {
                    continue;
                }
                for alt in cfg
                    .interface_alt_settings()
                    .filter(|a| a.alternate_setting() == 0)
                {
                    out.push(UsbInterfaceInfo {
                        number: alt.interface_number(),
                        class: alt.class(),
                        subclass: alt.subclass(),
                        protocol: alt.protocol(),
                        endpoints: alt
                            .endpoints()
                            .map(|ep| UsbEndpointInfo {
                                address: ep.address(),
                                kind: map_transfer_type(ep.transfer_type()),
                                max_packet_size: ep.max_packet_size() as u16,
                            })
                            .collect(),
                    });
                }
            }
            out
        });
        let list = from_descriptors.unwrap_or_else(|| {
            // Could not read descriptors (no access): fall back to the bare interface list.
            dev.interfaces()
                .map(|i| UsbInterfaceInfo {
                    number: i.interface_number(),
                    class: i.class(),
                    subclass: i.subclass(),
                    protocol: i.protocol(),
                    endpoints: Vec::new(),
                })
                .collect()
        });
        self.descriptor_cache.lock().insert(key, list.clone());
        list
    }

    fn to_info(&self, dev: &nusb::DeviceInfo) -> UsbDeviceInfo {
        let path = path_of(dev);
        let interfaces = self.interfaces_of(dev, &path);
        UsbDeviceInfo {
            path,
            vendor_id: dev.vendor_id(),
            product_id: dev.product_id(),
            serial_number: dev.serial_number().map(str::to_owned),
            manufacturer: dev.manufacturer_string().map(str::to_owned),
            product: dev.product_string().map(str::to_owned),
            port_chain: dev.port_chain().to_vec(),
            driver: dev.driver().map(str::to_owned),
            interfaces,
        }
    }
}

/// `usb:<bus id>-<port chain joined by '-'>`, e.g. `usb:PCIROOT(0)#PCI(1D07)-1-3`.
fn path_of(dev: &nusb::DeviceInfo) -> String {
    let chain: Vec<String> = dev.port_chain().iter().map(u8::to_string).collect();
    format!("usb:{}-{}", dev.bus_id(), chain.join("-"))
}

fn map_transfer_type(t: TransferType) -> UsbTransferKind {
    match t {
        TransferType::Control => UsbTransferKind::Control,
        TransferType::Isochronous => UsbTransferKind::Isochronous,
        TransferType::Bulk => UsbTransferKind::Bulk,
        TransferType::Interrupt => UsbTransferKind::Interrupt,
    }
}

impl UsbBackend for NusbBackend {
    fn name(&self) -> &str {
        "nusb"
    }

    fn enumerate(&self) -> Result<Vec<UsbDeviceInfo>> {
        let devices = nusb::list_devices()
            .wait()
            .map_err(|e| map_nusb_error(&e, "enumerate USB devices"))?;
        let list: Vec<UsbDeviceInfo> = devices
            // Root hubs and hubs are never claimable plugin targets.
            .filter(|d| d.class() != 0x09)
            .map(|d| self.to_info(&d))
            .collect();
        // Forget cache entries of devices that are gone.
        let live: std::collections::HashSet<&str> = list.iter().map(|i| i.path.as_str()).collect();
        self.descriptor_cache
            .lock()
            .retain(|(p, _), _| live.contains(p.as_str()));
        Ok(list)
    }

    fn open(&self, info: &UsbDeviceInfo, interface: u8) -> Result<Box<dyn UsbDevice>> {
        let devices = nusb::list_devices()
            .wait()
            .map_err(|e| map_nusb_error(&e, "enumerate USB devices"))?;
        let dev_info = devices
            .filter(|d| d.vendor_id() == info.vendor_id && d.product_id() == info.product_id)
            .find(|d| path_of(d) == info.path)
            .ok_or_else(|| Error::NotFound(info.path.clone()))?;
        let device = dev_info
            .open()
            .wait()
            .map_err(|e| map_nusb_error(&e, "open USB device"))?;
        let claimed = device
            .claim_interface(interface)
            .wait()
            .map_err(|e| map_nusb_error(&e, &format!("claim interface {interface}")))?;
        let endpoints = claimed
            .descriptor()
            .map(|d| {
                d.endpoints()
                    .map(|ep| {
                        (
                            ep.address(),
                            (map_transfer_type(ep.transfer_type()), ep.max_packet_size()),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Box::new(NusbDevice {
            info: info.clone(),
            interface_number: interface,
            handles: HashMap::new(),
            endpoints,
            claimed,
            _device: device,
        }))
    }
}

/// An open endpoint with its type and direction resolved.
enum EpHandle {
    BulkOut(Endpoint<Bulk, Out>),
    BulkIn(Endpoint<Bulk, In>),
    IntOut(Endpoint<Interrupt, Out>),
    IntIn(Endpoint<Interrupt, In>),
}

struct NusbDevice {
    info: UsbDeviceInfo,
    interface_number: u8,
    /// Endpoints are opened on first use. Declared before `claimed` so they drop first.
    handles: HashMap<u8, EpHandle>,
    /// Address -> (type, max packet size) of the claimed interface's current alt setting.
    endpoints: HashMap<u8, (UsbTransferKind, usize)>,
    claimed: Interface,
    _device: nusb::Device,
}

impl NusbDevice {
    fn handle(&mut self, address: u8) -> Result<&mut EpHandle> {
        if !self.handles.contains_key(&address) {
            let (kind, _) = self.endpoints.get(&address).copied().ok_or_else(|| {
                Error::InvalidArgument(format!(
                    "endpoint 0x{address:02x} does not exist on interface {}",
                    self.interface_number
                ))
            })?;
            let is_in = address & Direction::In as u8 != 0;
            let ctx = format!("open endpoint 0x{address:02x}");
            let handle = match (kind, is_in) {
                (UsbTransferKind::Bulk, false) => EpHandle::BulkOut(
                    self.claimed
                        .endpoint(address)
                        .map_err(|e| map_nusb_error(&e, &ctx))?,
                ),
                (UsbTransferKind::Bulk, true) => EpHandle::BulkIn(
                    self.claimed
                        .endpoint(address)
                        .map_err(|e| map_nusb_error(&e, &ctx))?,
                ),
                (UsbTransferKind::Interrupt, false) => EpHandle::IntOut(
                    self.claimed
                        .endpoint(address)
                        .map_err(|e| map_nusb_error(&e, &ctx))?,
                ),
                (UsbTransferKind::Interrupt, true) => EpHandle::IntIn(
                    self.claimed
                        .endpoint(address)
                        .map_err(|e| map_nusb_error(&e, &ctx))?,
                ),
                (other, _) => {
                    return Err(Error::InvalidArgument(format!(
                    "endpoint 0x{address:02x} is {other:?}; only bulk and interrupt are supported"
                )))
                }
            };
            self.handles.insert(address, handle);
        }
        Ok(self.handles.get_mut(&address).expect("just inserted"))
    }
}

macro_rules! write_via {
    ($ep:expr, $data:expr, $timeout:expr) => {{
        let completion = $ep.transfer_blocking(Buffer::from($data), $timeout);
        let status = completion.status;
        if matches!(status, Err(TransferError::Stall)) {
            let _ = $ep.clear_halt().wait();
        }
        (status, completion.actual_len)
    }};
}

macro_rules! read_via {
    ($ep:expr, $len:expr, $timeout:expr) => {{
        // IN transfers must be a nonzero multiple of the packet size.
        let packet = $ep.max_packet_size().max(1);
        let requested = $len.div_ceil(packet).max(1) * packet;
        let completion = $ep.transfer_blocking(Buffer::new(requested), $timeout);
        if matches!(completion.status, Err(TransferError::Stall)) {
            let _ = $ep.clear_halt().wait();
        }
        (completion.status, completion.actual_len, completion.buffer)
    }};
}

impl UsbDevice for NusbDevice {
    fn info(&self) -> &UsbDeviceInfo {
        &self.info
    }

    fn interface_number(&self) -> u8 {
        self.interface_number
    }

    fn write_endpoint(&mut self, endpoint: u8, data: &[u8], timeout_ms: u32) -> Result<usize> {
        if endpoint & 0x80 != 0 {
            return Err(Error::InvalidArgument(format!(
                "endpoint 0x{endpoint:02x} is an IN endpoint"
            )));
        }
        let timeout = Duration::from_millis(u64::from(timeout_ms));
        let (status, actual) = match self.handle(endpoint)? {
            EpHandle::BulkOut(ep) => write_via!(ep, data, timeout),
            EpHandle::IntOut(ep) => write_via!(ep, data, timeout),
            _ => unreachable!("direction checked above"),
        };
        match status {
            Ok(()) => Ok(actual),
            Err(TransferError::Cancelled) => Err(Error::Timeout),
            Err(e) => Err(map_transfer_error(e)),
        }
    }

    fn read_endpoint(&mut self, endpoint: u8, buf: &mut [u8], timeout_ms: u32) -> Result<usize> {
        if endpoint & 0x80 == 0 {
            return Err(Error::InvalidArgument(format!(
                "endpoint 0x{endpoint:02x} is an OUT endpoint"
            )));
        }
        let timeout = Duration::from_millis(u64::from(timeout_ms));
        let len = buf.len();
        let (status, actual, buffer) = match self.handle(endpoint)? {
            EpHandle::BulkIn(ep) => read_via!(ep, len, timeout),
            EpHandle::IntIn(ep) => read_via!(ep, len, timeout),
            _ => unreachable!("direction checked above"),
        };
        match status {
            // A cancelled (timed out) transfer may still carry a partial packet.
            Ok(()) | Err(TransferError::Cancelled) => {
                // `buffer` holds `actual` initialized bytes. If the caller's buffer is smaller
                // than the (packet-rounded) transfer, the excess is dropped.
                let n = actual.min(buffer.len()).min(buf.len());
                buf[..n].copy_from_slice(&buffer[..n]);
                Ok(n)
            }
            Err(e) => Err(map_transfer_error(e)),
        }
    }
}

fn map_transfer_error(e: TransferError) -> Error {
    match e {
        TransferError::Disconnected => Error::Disconnected,
        TransferError::Cancelled => Error::Timeout,
        other => Error::Transport(format!("USB transfer failed: {other}")),
    }
}

/// Windows error codes that mean "somebody else holds this device".
const WIN_BUSY_CODES: [u32; 4] = [
    5,    // ERROR_ACCESS_DENIED
    32,   // ERROR_SHARING_VIOLATION
    170,  // ERROR_BUSY
    2404, // ERROR_DEVICE_IN_USE
];

fn map_nusb_error(e: &nusb::Error, action: &str) -> Error {
    let held_elsewhere = match e.kind() {
        ErrorKind::Disconnected => return Error::Disconnected,
        ErrorKind::Busy | ErrorKind::PermissionDenied => true,
        ErrorKind::Unsupported => {
            return Error::Transport(format!(
                "{action}: {e}. The interface is not bound to WinUSB; install the WinUSB binding \
                 (vendor software such as L-Connect does this) or pick another interface"
            ))
        }
        _ => cfg!(windows) && e.os_error().is_some_and(|c| WIN_BUSY_CODES.contains(&c)),
    };
    if held_elsewhere {
        Error::PermissionDenied(format!(
            "{action}: {e}. Another program is probably holding the device; close vendor \
             software such as L-Connect and try again"
        ))
    } else {
        Error::Transport(format!("{action}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read-only smoke test against the real USB stack: enumeration must work and every
    /// path must be unique. Skipped silently when the host has no USB stack.
    #[test]
    fn enumerate_real_bus_has_unique_paths() {
        let Ok(backend) = NusbBackend::new() else {
            return;
        };
        let list = backend.enumerate().unwrap();
        let mut paths: Vec<&str> = list.iter().map(|d| d.path.as_str()).collect();
        let n = paths.len();
        paths.sort_unstable();
        paths.dedup();
        assert_eq!(paths.len(), n, "duplicate USB paths: {list:?}");
        assert!(list.iter().all(|d| d.path.starts_with("usb:")));
    }
}
