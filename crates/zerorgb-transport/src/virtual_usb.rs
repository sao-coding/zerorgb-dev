//! Scriptable in-memory USB devices for tests, the demo and the `plugin_run` harness.
//!
//! A virtual USB device records every OUT write per endpoint, serves queued IN data, and can
//! react to writes with *response rules*: "when an OUT write on endpoint X starts with prefix P,
//! queue bytes R on IN endpoint Y". Opening claims the device exclusively (like WinUSB):
//! a second `open` fails with `PermissionDenied` until the first handle is dropped.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use parking_lot::Mutex;
use zerorgb_core::transport::{
    UsbBackend, UsbDevice, UsbDeviceInfo, UsbEndpointInfo, UsbInterfaceInfo, UsbTransferKind,
};
use zerorgb_core::{Error, Result};

/// Description of a virtual USB device.
#[derive(Debug, Clone)]
pub struct VirtualUsbSpec {
    /// Becomes path `"virtual-usb:<name>"` and the product string.
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub serial_number: Option<String>,
    pub port_chain: Vec<u8>,
    pub driver: Option<String>,
    pub interfaces: Vec<UsbInterfaceInfo>,
}

impl VirtualUsbSpec {
    /// One interface (0) with bulk OUT `0x01` and bulk IN `0x81`, 64 byte packets, bound to WinUSB.
    pub fn new(name: &str, vendor_id: u16, product_id: u16) -> Self {
        Self {
            name: name.to_owned(),
            vendor_id,
            product_id,
            serial_number: None,
            port_chain: vec![1],
            driver: Some("WINUSB".to_owned()),
            interfaces: vec![UsbInterfaceInfo {
                number: 0,
                class: 0xFF,
                subclass: 0,
                protocol: 0,
                endpoints: vec![
                    UsbEndpointInfo {
                        address: 0x01,
                        kind: UsbTransferKind::Bulk,
                        max_packet_size: 64,
                    },
                    UsbEndpointInfo {
                        address: 0x81,
                        kind: UsbTransferKind::Bulk,
                        max_packet_size: 64,
                    },
                ],
            }],
        }
    }

    pub fn with_serial(mut self, serial: &str) -> Self {
        self.serial_number = Some(serial.to_owned());
        self
    }

    pub fn with_port_chain(mut self, chain: &[u8]) -> Self {
        self.port_chain = chain.to_vec();
        self
    }

    pub fn with_interfaces(mut self, interfaces: Vec<UsbInterfaceInfo>) -> Self {
        self.interfaces = interfaces;
        self
    }
}

#[derive(Debug, Clone)]
struct ResponseRule {
    out_endpoint: u8,
    prefix: Vec<u8>,
    in_endpoint: u8,
    response: Vec<u8>,
}

struct DeviceState {
    info: UsbDeviceInfo,
    connected: bool,
    /// An open handle exists (exclusive access).
    claimed: bool,
    /// `open` always fails with `PermissionDenied` (simulates vendor software holding it).
    busy: bool,
    /// Chronological `(endpoint, data)` OUT writes.
    writes: Vec<(u8, Vec<u8>)>,
    inputs: HashMap<u8, VecDeque<Vec<u8>>>,
    rules: Vec<ResponseRule>,
}

type SharedDevice = Arc<Mutex<DeviceState>>;

/// Inspect / drive a virtual USB device from tests.
#[derive(Clone)]
pub struct VirtualUsbHandle {
    state: SharedDevice,
}

impl VirtualUsbHandle {
    /// All OUT writes in order, as `(endpoint address, data)`.
    pub fn all_writes(&self) -> Vec<(u8, Vec<u8>)> {
        self.state.lock().writes.clone()
    }

    /// OUT writes to one endpoint, in order.
    pub fn writes(&self, endpoint: u8) -> Vec<Vec<u8>> {
        self.state
            .lock()
            .writes
            .iter()
            .filter(|(e, _)| *e == endpoint)
            .map(|(_, d)| d.clone())
            .collect()
    }

    /// Queue a packet to be returned by the next `read_endpoint` on `endpoint` (IN address).
    pub fn push_in(&self, endpoint: u8, data: Vec<u8>) {
        self.state
            .lock()
            .inputs
            .entry(endpoint)
            .or_default()
            .push_back(data);
    }

    /// When an OUT write on `out_endpoint` starts with `prefix`, queue `response` on
    /// `in_endpoint`. Every matching rule fires, in registration order.
    pub fn respond_to(&self, out_endpoint: u8, prefix: &[u8], in_endpoint: u8, response: Vec<u8>) {
        self.state.lock().rules.push(ResponseRule {
            out_endpoint,
            prefix: prefix.to_vec(),
            in_endpoint,
            response,
        });
    }

    /// Simulate another program holding the interface: `open` fails with `PermissionDenied`.
    pub fn set_busy(&self, busy: bool) {
        self.state.lock().busy = busy;
    }

    /// Remove the device (enumerate no longer lists it; IO on open handles returns Disconnected).
    pub fn unplug(&self) {
        self.state.lock().connected = false;
    }
}

#[derive(Default)]
pub struct VirtualUsbBackend {
    devices: Mutex<Vec<SharedDevice>>,
}

impl VirtualUsbBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a device. A spec whose path equals a connected device replaces it (the old one is
    /// unplugged).
    pub fn add_device(&self, spec: VirtualUsbSpec) -> VirtualUsbHandle {
        let path = format!("virtual-usb:{}", spec.name);
        let info = UsbDeviceInfo {
            path: path.clone(),
            vendor_id: spec.vendor_id,
            product_id: spec.product_id,
            serial_number: spec.serial_number,
            manufacturer: Some("zerorgb".to_owned()),
            product: Some(spec.name),
            port_chain: spec.port_chain,
            driver: spec.driver,
            interfaces: spec.interfaces,
        };
        self.add_device_info(info)
    }

    /// Adds a device from a complete [`UsbDeviceInfo`] (custom path etc.). Same replacement
    /// rule as [`add_device`](Self::add_device).
    pub fn add_device_info(&self, info: UsbDeviceInfo) -> VirtualUsbHandle {
        let path = info.path.clone();
        let state = Arc::new(Mutex::new(DeviceState {
            info,
            connected: true,
            claimed: false,
            busy: false,
            writes: Vec::new(),
            inputs: HashMap::new(),
            rules: Vec::new(),
        }));
        let mut devices = self.devices.lock();
        devices.retain(|d| {
            let mut d = d.lock();
            let same = d.info.path == path;
            if same {
                d.connected = false;
            }
            !same
        });
        devices.push(Arc::clone(&state));
        VirtualUsbHandle { state }
    }
}

impl UsbBackend for VirtualUsbBackend {
    fn name(&self) -> &str {
        "virtual-usb"
    }

    fn enumerate(&self) -> Result<Vec<UsbDeviceInfo>> {
        Ok(self
            .devices
            .lock()
            .iter()
            .filter_map(|d| {
                let d = d.lock();
                d.connected.then(|| d.info.clone())
            })
            .collect())
    }

    fn open(&self, info: &UsbDeviceInfo, interface: u8) -> Result<Box<dyn UsbDevice>> {
        let devices = self.devices.lock();
        for d in devices.iter() {
            let mut guard = d.lock();
            if !guard.connected || guard.info.path != info.path {
                continue;
            }
            if guard.busy || guard.claimed {
                return Err(Error::PermissionDenied(format!(
                    "{}: interface is held by another program (vendor software such as L-Connect?)",
                    info.path
                )));
            }
            let iface = guard.info.interfaces.iter().find(|i| i.number == interface);
            if !guard.info.interfaces.is_empty() && iface.is_none() {
                return Err(Error::NotFound(format!(
                    "{}: no interface {interface}",
                    info.path
                )));
            }
            let endpoints = iface
                .map(|i| i.endpoints.iter().map(|e| e.address).collect())
                .unwrap_or_default();
            guard.claimed = true;
            return Ok(Box::new(VirtualOpenUsb {
                state: Arc::clone(d),
                info: guard.info.clone(),
                interface,
                endpoints,
            }));
        }
        Err(Error::NotFound(info.path.clone()))
    }
}

struct VirtualOpenUsb {
    state: SharedDevice,
    info: UsbDeviceInfo,
    interface: u8,
    /// Endpoint addresses of the claimed interface; empty = unrestricted.
    endpoints: Vec<u8>,
}

impl Drop for VirtualOpenUsb {
    fn drop(&mut self) {
        self.state.lock().claimed = false;
    }
}

impl VirtualOpenUsb {
    fn check(&self, endpoint: u8) -> Result<parking_lot::MutexGuard<'_, DeviceState>> {
        let guard = self.state.lock();
        if !guard.connected {
            return Err(Error::Disconnected);
        }
        if !self.endpoints.is_empty() && !self.endpoints.contains(&endpoint) {
            return Err(Error::InvalidArgument(format!(
                "endpoint 0x{endpoint:02x} does not exist on interface {}",
                self.interface
            )));
        }
        Ok(guard)
    }
}

impl UsbDevice for VirtualOpenUsb {
    fn info(&self) -> &UsbDeviceInfo {
        &self.info
    }

    fn interface_number(&self) -> u8 {
        self.interface
    }

    fn write_endpoint(&mut self, endpoint: u8, data: &[u8], _timeout_ms: u32) -> Result<usize> {
        if endpoint & 0x80 != 0 {
            return Err(Error::InvalidArgument(format!(
                "endpoint 0x{endpoint:02x} is an IN endpoint"
            )));
        }
        let mut state = self.check(endpoint)?;
        state.writes.push((endpoint, data.to_vec()));
        let fired: Vec<(u8, Vec<u8>)> = state
            .rules
            .iter()
            .filter(|r| r.out_endpoint == endpoint && data.starts_with(&r.prefix))
            .map(|r| (r.in_endpoint, r.response.clone()))
            .collect();
        for (in_ep, response) in fired {
            state.inputs.entry(in_ep).or_default().push_back(response);
        }
        Ok(data.len())
    }

    fn read_endpoint(&mut self, endpoint: u8, buf: &mut [u8], _timeout_ms: u32) -> Result<usize> {
        if endpoint & 0x80 == 0 {
            return Err(Error::InvalidArgument(format!(
                "endpoint 0x{endpoint:02x} is an OUT endpoint"
            )));
        }
        let mut state = self.check(endpoint)?;
        // Never blocks: queued data immediately, else Ok(0) (timeout).
        let Some(packet) = state
            .inputs
            .get_mut(&endpoint)
            .and_then(VecDeque::pop_front)
        else {
            return Ok(0);
        };
        let n = packet.len().min(buf.len());
        buf[..n].copy_from_slice(&packet[..n]);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn backend() -> (VirtualUsbBackend, VirtualUsbHandle) {
        let b = VirtualUsbBackend::new();
        let h = b.add_device(VirtualUsbSpec::new("tx", 0x0416, 0x8040).with_port_chain(&[1, 3]));
        (b, h)
    }

    #[test]
    fn enumerate_and_record_writes_per_endpoint() {
        let (b, h) = backend();
        let list = b.enumerate().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].path, "virtual-usb:tx");
        assert_eq!(list[0].port_chain, vec![1, 3]);
        let mut dev = b.open(&list[0], 0).unwrap();
        assert_eq!(dev.interface_number(), 0);
        assert_eq!(dev.write_endpoint(0x01, &[1, 2, 3], 100).unwrap(), 3);
        assert_eq!(h.writes(0x01), vec![vec![1, 2, 3]]);
        assert_eq!(h.all_writes(), vec![(0x01, vec![1, 2, 3])]);
        assert!(matches!(
            dev.write_endpoint(0x02, &[0], 100),
            Err(Error::InvalidArgument(_))
        ));
        assert!(matches!(
            dev.write_endpoint(0x81, &[0], 100),
            Err(Error::InvalidArgument(_))
        ));
    }

    #[test]
    fn queued_in_data_and_timeout() {
        let (b, h) = backend();
        let mut dev = b.open(&b.enumerate().unwrap()[0], 0).unwrap();
        let mut buf = [0u8; 4];
        assert_eq!(dev.read_endpoint(0x81, &mut buf, 10).unwrap(), 0);
        h.push_in(0x81, vec![9, 8, 7, 6, 5]);
        assert_eq!(dev.read_endpoint(0x81, &mut buf, 10).unwrap(), 4);
        assert_eq!(buf, [9, 8, 7, 6]);
        assert!(matches!(
            dev.read_endpoint(0x01, &mut buf, 10),
            Err(Error::InvalidArgument(_))
        ));
    }

    #[test]
    fn response_rules_fire_on_prefix() {
        let (b, h) = backend();
        h.respond_to(0x01, &[0xA0], 0x81, vec![0xA0, 0x01]);
        h.respond_to(0x01, &[0xB0, 0x01], 0x81, vec![0xB0]);
        let mut dev = b.open(&b.enumerate().unwrap()[0], 0).unwrap();
        dev.write_endpoint(0x01, &[0xC0], 100).unwrap();
        dev.write_endpoint(0x01, &[0xB0, 0x02], 100).unwrap();
        let mut buf = [0u8; 8];
        assert_eq!(dev.read_endpoint(0x81, &mut buf, 10).unwrap(), 0);
        dev.write_endpoint(0x01, &[0xA0, 0xFF], 100).unwrap();
        dev.write_endpoint(0x01, &[0xB0, 0x01, 0x55], 100).unwrap();
        assert_eq!(dev.read_endpoint(0x81, &mut buf, 10).unwrap(), 2);
        assert_eq!(&buf[..2], &[0xA0, 0x01]);
        assert_eq!(dev.read_endpoint(0x81, &mut buf, 10).unwrap(), 1);
        assert_eq!(buf[0], 0xB0);
    }

    #[test]
    fn exclusive_claim_and_busy() {
        let (b, h) = backend();
        let info = b.enumerate().unwrap().remove(0);
        let first = b.open(&info, 0).unwrap();
        assert!(matches!(b.open(&info, 0), Err(Error::PermissionDenied(_))));
        drop(first);
        let again = b.open(&info, 0).unwrap();
        drop(again);
        h.set_busy(true);
        assert!(matches!(b.open(&info, 0), Err(Error::PermissionDenied(_))));
        h.set_busy(false);
        assert!(b.open(&info, 0).is_ok());
        assert!(matches!(b.open(&info, 5), Err(Error::NotFound(_))));
    }

    #[test]
    fn unplug_disconnects() {
        let (b, h) = backend();
        let info = b.enumerate().unwrap().remove(0);
        let mut dev = b.open(&info, 0).unwrap();
        h.unplug();
        assert!(b.enumerate().unwrap().is_empty());
        assert!(matches!(
            dev.write_endpoint(0x01, &[0], 10),
            Err(Error::Disconnected)
        ));
        let mut buf = [0u8; 2];
        assert!(matches!(
            dev.read_endpoint(0x81, &mut buf, 10),
            Err(Error::Disconnected)
        ));
        assert!(matches!(b.open(&info, 0), Err(Error::NotFound(_))));
    }
}
