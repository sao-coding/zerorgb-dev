//! In-memory HID devices for tests and for running the whole stack without hardware.
//! Default demo device: pid.codes test VID/PID 0x1209:0x0001.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use parking_lot::Mutex;
use zerorgb_core::transport::{HidBackend, HidDevice, HidDeviceInfo};
use zerorgb_core::{Error, Result};

pub const DEMO_VID: u16 = 0x1209;
pub const DEMO_PID: u16 = 0x0001;

#[derive(Debug, Clone)]
pub struct VirtualDeviceSpec {
    /// Becomes path `"virtual:<name>"` and the product string.
    pub name: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub serial_number: Option<String>,
}

/// Mutable state of one virtual device, shared between the backend, the test handle
/// and every device opened from it.
#[derive(Default)]
struct DeviceState {
    info: Option<HidDeviceInfo>,
    connected: bool,
    writes: Vec<Vec<u8>>,
    features_sent: Vec<Vec<u8>>,
    feature_responses: HashMap<u8, Vec<u8>>,
    inputs: VecDeque<Vec<u8>>,
    /// `(prefix, input report)`: queued on `inputs` when an output report starts with `prefix`.
    write_rules: Vec<(Vec<u8>, Vec<u8>)>,
    /// Same, triggered by feature report SET.
    feature_rules: Vec<(Vec<u8>, Vec<u8>)>,
}

type SharedDevice = Arc<Mutex<DeviceState>>;

/// Inspect / drive a virtual device from tests.
#[derive(Clone)]
pub struct VirtualHandle {
    state: SharedDevice,
}

impl VirtualHandle {
    /// All output reports written so far (including report id byte).
    pub fn writes(&self) -> Vec<Vec<u8>> {
        self.state.lock().writes.clone()
    }
    /// All feature reports sent so far.
    pub fn features_sent(&self) -> Vec<Vec<u8>> {
        self.state.lock().features_sent.clone()
    }
    /// Reply to GET feature report `report_id` with `data` (data[0] == report_id).
    pub fn set_feature_response(&self, report_id: u8, data: Vec<u8>) {
        self.state.lock().feature_responses.insert(report_id, data);
    }
    /// Queue an input report to be returned by `read_timeout`.
    pub fn push_input(&self, data: Vec<u8>) {
        self.state.lock().inputs.push_back(data);
    }
    /// When an output report starts with `prefix`, queue `input` as an input report.
    pub fn respond_to_write(&self, prefix: &[u8], input: Vec<u8>) {
        self.state.lock().write_rules.push((prefix.to_vec(), input));
    }
    /// When a feature report SET starts with `prefix`, queue `input` as an input report.
    pub fn respond_to_feature(&self, prefix: &[u8], input: Vec<u8>) {
        self.state
            .lock()
            .feature_rules
            .push((prefix.to_vec(), input));
    }
    /// Remove the device (enumerate no longer lists it; IO on open handles returns Disconnected).
    pub fn unplug(&self) {
        self.state.lock().connected = false;
    }
}

pub struct VirtualBackend {
    devices: Mutex<Vec<SharedDevice>>,
}

impl VirtualBackend {
    pub fn new() -> Self {
        Self {
            devices: Mutex::new(Vec::new()),
        }
    }

    /// Adds a device. Adding a spec whose path equals an existing connected device replaces
    /// it: the old device is unplugged, so handles opened on it report `Disconnected`.
    pub fn add_device(&self, spec: VirtualDeviceSpec) -> VirtualHandle {
        let info = HidDeviceInfo {
            path: format!("virtual:{}", spec.name),
            vendor_id: spec.vendor_id,
            product_id: spec.product_id,
            usage_page: spec.usage_page,
            usage: 1,
            interface_number: 0,
            serial_number: spec.serial_number,
            manufacturer: Some("zerorgb".to_owned()),
            product: Some(spec.name),
        };
        self.add_device_info(info)
    }

    /// Adds a device from a complete [`HidDeviceInfo`] (custom path, usage, interface number).
    /// Same replacement rule as [`add_device`](Self::add_device).
    pub fn add_device_info(&self, info: HidDeviceInfo) -> VirtualHandle {
        let path = info.path.clone();
        let state = Arc::new(Mutex::new(DeviceState {
            info: Some(info),
            connected: true,
            ..DeviceState::default()
        }));

        let mut devices = self.devices.lock();
        devices.retain(|d| {
            let mut d = d.lock();
            let same_path = d.info.as_ref().is_some_and(|i| i.path == path);
            if same_path {
                d.connected = false;
            }
            !same_path
        });
        devices.push(Arc::clone(&state));

        VirtualHandle { state }
    }

    /// Backend with one demo device "zerorgb-demo-strip" (0x1209:0x0001, usage page 0xFF00).
    pub fn with_demo_device() -> (Self, VirtualHandle) {
        let backend = Self::new();
        let handle = backend.add_device(VirtualDeviceSpec {
            name: "zerorgb-demo-strip".to_owned(),
            vendor_id: DEMO_VID,
            product_id: DEMO_PID,
            usage_page: 0xFF00,
            serial_number: Some("DEMO0001".to_owned()),
        });
        // Feature report 0x03 answers with 1200 rpm (0x04B0, little-endian), used by the demo plugin.
        handle.set_feature_response(0x03, vec![0x03, 0x04, 0xB0]);
        (backend, handle)
    }
}

impl Default for VirtualBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl HidBackend for VirtualBackend {
    fn name(&self) -> &str {
        "virtual"
    }

    fn enumerate(&self) -> Result<Vec<HidDeviceInfo>> {
        let devices = self.devices.lock();
        Ok(devices
            .iter()
            .filter_map(|d| {
                let d = d.lock();
                if d.connected {
                    d.info.clone()
                } else {
                    None
                }
            })
            .collect())
    }

    fn open(&self, info: &HidDeviceInfo) -> Result<Box<dyn HidDevice>> {
        let devices = self.devices.lock();
        for d in devices.iter() {
            let guard = d.lock();
            let matches =
                guard.connected && guard.info.as_ref().is_some_and(|i| i.path == info.path);
            drop(guard);
            if matches {
                return Ok(Box::new(VirtualOpenDevice {
                    state: Arc::clone(d),
                    info: info.clone(),
                }));
            }
        }
        Err(Error::NotFound(info.path.clone()))
    }
}

/// A device opened from a [`VirtualBackend`].
struct VirtualOpenDevice {
    state: SharedDevice,
    info: HidDeviceInfo,
}

impl VirtualOpenDevice {
    /// Locks the state, failing with `Disconnected` if the device was unplugged.
    fn connected_state(&self) -> Result<parking_lot::MutexGuard<'_, DeviceState>> {
        let guard = self.state.lock();
        if guard.connected {
            Ok(guard)
        } else {
            Err(Error::Disconnected)
        }
    }
}

impl HidDevice for VirtualOpenDevice {
    fn info(&self) -> &HidDeviceInfo {
        &self.info
    }

    fn write(&mut self, data: &[u8]) -> Result<usize> {
        let mut state = self.connected_state()?;
        state.writes.push(data.to_vec());
        let fired: Vec<Vec<u8>> = state
            .write_rules
            .iter()
            .filter(|(p, _)| data.starts_with(p))
            .map(|(_, r)| r.clone())
            .collect();
        state.inputs.extend(fired);
        Ok(data.len())
    }

    fn send_feature_report(&mut self, data: &[u8]) -> Result<()> {
        let mut state = self.connected_state()?;
        state.features_sent.push(data.to_vec());
        let fired: Vec<Vec<u8>> = state
            .feature_rules
            .iter()
            .filter(|(p, _)| data.starts_with(p))
            .map(|(_, r)| r.clone())
            .collect();
        state.inputs.extend(fired);
        Ok(())
    }

    fn get_feature_report(&mut self, buf: &mut [u8]) -> Result<usize> {
        let report_id = *buf
            .first()
            .ok_or_else(|| Error::InvalidArgument("feature buffer is empty".into()))?;
        let state = self.connected_state()?;
        let response = state.feature_responses.get(&report_id).ok_or_else(|| {
            Error::Transport(format!(
                "no feature response configured for report 0x{report_id:02X}"
            ))
        })?;
        let n = response.len().min(buf.len());
        buf[..n].copy_from_slice(&response[..n]);
        Ok(n)
    }

    fn read_timeout(&mut self, buf: &mut [u8], _timeout_ms: i32) -> Result<usize> {
        // Never blocks: returns queued input immediately, or Ok(0) (timeout) when empty.
        let Some(report) = self.connected_state()?.inputs.pop_front() else {
            return Ok(0);
        };
        let n = report.len().min(buf.len());
        buf[..n].copy_from_slice(&report[..n]);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str) -> VirtualDeviceSpec {
        VirtualDeviceSpec {
            name: name.to_owned(),
            vendor_id: 0x1234,
            product_id: 0x5678,
            usage_page: 0xFF01,
            serial_number: None,
        }
    }

    #[test]
    fn enumerate_reports_info_fields() {
        let backend = VirtualBackend::new();
        backend.add_device(spec("strip"));
        let list = backend.enumerate().unwrap();
        assert_eq!(list.len(), 1);
        let info = &list[0];
        assert_eq!(info.path, "virtual:strip");
        assert_eq!(info.product.as_deref(), Some("strip"));
        assert_eq!(info.manufacturer.as_deref(), Some("zerorgb"));
        assert_eq!(info.usage_page, 0xFF01);
        assert_eq!(info.usage, 1);
        assert_eq!(info.interface_number, 0);
    }

    #[test]
    fn writes_and_features_are_recorded() {
        let backend = VirtualBackend::new();
        let handle = backend.add_device(spec("dev"));
        let info = backend.enumerate().unwrap().remove(0);
        let mut dev = backend.open(&info).unwrap();

        assert_eq!(dev.write(&[0x00, 1, 2]).unwrap(), 3);
        dev.send_feature_report(&[0x05, 9]).unwrap();
        assert_eq!(handle.writes(), vec![vec![0x00, 1, 2]]);
        assert_eq!(handle.features_sent(), vec![vec![0x05, 9]]);
    }

    #[test]
    fn feature_get_uses_configured_response() {
        let backend = VirtualBackend::new();
        let handle = backend.add_device(spec("dev"));
        handle.set_feature_response(0x03, vec![0x03, 0x04, 0xB0]);
        let info = backend.enumerate().unwrap().remove(0);
        let mut dev = backend.open(&info).unwrap();

        let mut buf = [0x03u8, 0];
        assert_eq!(dev.get_feature_report(&mut buf).unwrap(), 2);
        assert_eq!(buf, [0x03, 0x04]);

        let mut big = [0xAAu8; 4];
        big[0] = 0x03;
        assert_eq!(dev.get_feature_report(&mut big).unwrap(), 3);
        assert_eq!(big, [0x03, 0x04, 0xB0, 0xAA]);

        let mut none = [0x07u8, 0];
        assert!(matches!(
            dev.get_feature_report(&mut none),
            Err(Error::Transport(_))
        ));
    }

    #[test]
    fn read_timeout_pops_inputs_then_returns_zero() {
        let backend = VirtualBackend::new();
        let handle = backend.add_device(spec("dev"));
        handle.push_input(vec![0x01, 0x02]);
        let info = backend.enumerate().unwrap().remove(0);
        let mut dev = backend.open(&info).unwrap();

        let mut buf = [0u8; 8];
        assert_eq!(dev.read_timeout(&mut buf, 10).unwrap(), 2);
        assert_eq!(&buf[..2], &[0x01, 0x02]);
        assert_eq!(dev.read_timeout(&mut buf, 10).unwrap(), 0);
    }

    #[test]
    fn unplug_hides_device_and_disconnects_open_handles() {
        let backend = VirtualBackend::new();
        let handle = backend.add_device(spec("dev"));
        let info = backend.enumerate().unwrap().remove(0);
        let mut dev = backend.open(&info).unwrap();

        handle.unplug();
        assert!(backend.enumerate().unwrap().is_empty());
        assert!(matches!(dev.write(&[0]), Err(Error::Disconnected)));
        assert!(matches!(
            dev.send_feature_report(&[0]),
            Err(Error::Disconnected)
        ));
        let mut buf = [0u8; 2];
        assert!(matches!(
            dev.get_feature_report(&mut buf),
            Err(Error::Disconnected)
        ));
        assert!(matches!(
            dev.read_timeout(&mut buf, 0),
            Err(Error::Disconnected)
        ));
        assert!(matches!(backend.open(&info), Err(Error::NotFound(_))));
    }

    #[test]
    fn open_missing_path_is_not_found() {
        let backend = VirtualBackend::new();
        let info = HidDeviceInfo {
            path: "virtual:nope".into(),
            vendor_id: 0,
            product_id: 0,
            usage_page: 0,
            usage: 0,
            interface_number: 0,
            serial_number: None,
            manufacturer: None,
            product: None,
        };
        assert!(matches!(backend.open(&info), Err(Error::NotFound(_))));
    }

    #[test]
    fn demo_device_answers_fan_rpm_query() {
        let (backend, handle) = VirtualBackend::with_demo_device();
        let list = backend.enumerate().unwrap();
        assert_eq!(list.len(), 1);
        let info = &list[0];
        assert_eq!(info.path, "virtual:zerorgb-demo-strip");
        assert_eq!(info.vendor_id, DEMO_VID);
        assert_eq!(info.product_id, DEMO_PID);
        assert_eq!(info.usage_page, 0xFF00);
        assert_eq!(info.serial_number.as_deref(), Some("DEMO0001"));

        let mut dev = backend.open(info).unwrap();
        let mut buf = [0x03u8, 0, 0];
        assert_eq!(dev.get_feature_report(&mut buf).unwrap(), 3);
        assert_eq!(buf, [0x03, 0x04, 0xB0]);
        handle.unplug();
    }
}
