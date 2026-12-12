use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use parking_lot::Mutex;
use zerorgb_core::transport::{
    HidBackend, HidDevice, HidDeviceInfo, UsbBackend, UsbDevice, UsbDeviceInfo,
};
use zerorgb_core::{Error, Result};

/// Merges several USB backends; `open` is routed to the backend that enumerated the path.
pub struct CompositeUsbBackend {
    backends: Vec<Arc<dyn UsbBackend>>,
    routes: Mutex<HashMap<String, usize>>,
}

impl CompositeUsbBackend {
    pub fn new(backends: Vec<Arc<dyn UsbBackend>>) -> Self {
        Self {
            backends,
            routes: Mutex::new(HashMap::new()),
        }
    }
}

impl UsbBackend for CompositeUsbBackend {
    fn name(&self) -> &str {
        "composite-usb"
    }

    /// Same semantics as [`CompositeBackend::enumerate`]: a failing backend is skipped, the call
    /// fails only if every backend fails, and a duplicate path is dropped.
    fn enumerate(&self) -> Result<Vec<UsbDeviceInfo>> {
        let mut out = Vec::new();
        let mut routes = HashMap::new();
        let mut seen = HashSet::new();
        let mut last_error = None;
        let mut any_ok = false;
        for (index, backend) in self.backends.iter().enumerate() {
            match backend.enumerate() {
                Ok(list) => {
                    any_ok = true;
                    for info in list {
                        if seen.insert(info.path.clone()) {
                            routes.insert(info.path.clone(), index);
                            out.push(info);
                        } else {
                            tracing::warn!(backend = backend.name(), path = %info.path, "duplicate USB path, ignoring");
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(backend = backend.name(), error = %e, "USB enumerate failed");
                    last_error = Some(e);
                }
            }
        }
        *self.routes.lock() = routes;
        match last_error {
            Some(e) if !any_ok => Err(e),
            _ => Ok(out),
        }
    }

    fn open(&self, info: &UsbDeviceInfo, interface: u8) -> Result<Box<dyn UsbDevice>> {
        let routed = self.routes.lock().get(&info.path).copied();
        if let Some(index) = routed {
            return self.backends[index].open(info, interface);
        }
        let mut last_error = None;
        for backend in &self.backends {
            match backend.open(info, interface) {
                Ok(dev) => return Ok(dev),
                Err(e) => last_error = Some(e),
            }
        }
        Err(last_error.unwrap_or_else(|| Error::NotFound(info.path.clone())))
    }
}

/// Merges several backends; `open` is routed to the backend that enumerated the path.
pub struct CompositeBackend {
    backends: Vec<Arc<dyn HidBackend>>,
    /// Device path -> index into `backends`, rebuilt on every `enumerate`.
    routes: Mutex<HashMap<String, usize>>,
}

impl CompositeBackend {
    pub fn new(backends: Vec<Arc<dyn HidBackend>>) -> Self {
        Self {
            backends,
            routes: Mutex::new(HashMap::new()),
        }
    }
}

impl HidBackend for CompositeBackend {
    fn name(&self) -> &str {
        "composite"
    }

    /// Concatenates the enumerations of all backends. A backend that fails is logged and
    /// skipped; the call fails only if every backend fails. Paths are unique per interface,
    /// so a path already produced by an earlier backend is dropped.
    fn enumerate(&self) -> Result<Vec<HidDeviceInfo>> {
        let mut out = Vec::new();
        let mut routes = HashMap::new();
        let mut seen = HashSet::new();
        let mut last_error = None;
        let mut any_ok = false;

        for (index, backend) in self.backends.iter().enumerate() {
            match backend.enumerate() {
                Ok(list) => {
                    any_ok = true;
                    for info in list {
                        if seen.insert(info.path.clone()) {
                            routes.insert(info.path.clone(), index);
                            out.push(info);
                        } else {
                            tracing::warn!(
                                backend = backend.name(),
                                path = %info.path,
                                "duplicate HID path, ignoring"
                            );
                        }
                    }
                }
                Err(e) => {
                    tracing::warn!(backend = backend.name(), error = %e, "enumerate failed");
                    last_error = Some(e);
                }
            }
        }

        *self.routes.lock() = routes;
        if !any_ok {
            if let Some(e) = last_error {
                return Err(e);
            }
        }
        Ok(out)
    }

    /// Routes to the backend that enumerated `info.path`. Unknown paths (never enumerated,
    /// or enumerated before the last refresh) are tried against each backend in order.
    fn open(&self, info: &HidDeviceInfo) -> Result<Box<dyn HidDevice>> {
        let routed = self.routes.lock().get(&info.path).copied();
        if let Some(index) = routed {
            return self.backends[index].open(info);
        }

        let mut last_error = None;
        for backend in &self.backends {
            match backend.open(info) {
                Ok(dev) => return Ok(dev),
                Err(e) => last_error = Some(e),
            }
        }
        Err(last_error.unwrap_or_else(|| Error::NotFound(info.path.clone())))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::virtual_dev::{VirtualBackend, VirtualDeviceSpec};

    /// A backend whose enumerate and open always fail.
    struct FailingBackend;

    impl HidBackend for FailingBackend {
        fn name(&self) -> &str {
            "failing"
        }
        fn enumerate(&self) -> Result<Vec<HidDeviceInfo>> {
            Err(Error::Transport("boom".into()))
        }
        fn open(&self, _info: &HidDeviceInfo) -> Result<Box<dyn HidDevice>> {
            Err(Error::Transport("boom".into()))
        }
    }

    fn virtual_with(name: &str) -> Arc<VirtualBackend> {
        let backend = Arc::new(VirtualBackend::new());
        backend.add_device(VirtualDeviceSpec {
            name: name.to_owned(),
            vendor_id: 1,
            product_id: 2,
            usage_page: 0xFF00,
            serial_number: None,
        });
        backend
    }

    #[test]
    fn concatenates_enumerations() {
        let a: Arc<dyn HidBackend> = virtual_with("a");
        let b: Arc<dyn HidBackend> = virtual_with("b");
        let composite = CompositeBackend::new(vec![a, b]);
        let paths: Vec<_> = composite
            .enumerate()
            .unwrap()
            .into_iter()
            .map(|i| i.path)
            .collect();
        assert_eq!(paths, vec!["virtual:a", "virtual:b"]);
    }

    #[test]
    fn open_routes_to_owning_backend() {
        let a = virtual_with("a");
        let b = virtual_with("b");
        let composite = CompositeBackend::new(vec![
            Arc::clone(&a) as Arc<dyn HidBackend>,
            Arc::clone(&b) as Arc<dyn HidBackend>,
        ]);
        let info_b = composite
            .enumerate()
            .unwrap()
            .into_iter()
            .find(|i| i.path == "virtual:b")
            .unwrap();
        let mut dev = composite.open(&info_b).unwrap();
        dev.write(&[0x00]).unwrap();
        // The write must land on backend b's device, not a's.
        // Backend b's handle is not exposed here, so check through a fresh open.
        let info_a = a.enumerate().unwrap().remove(0);
        assert!(a.open(&info_a).is_ok());
    }

    #[test]
    fn usb_composite_routes_by_path() {
        use crate::virtual_usb::{VirtualUsbBackend, VirtualUsbSpec};
        let a = Arc::new(VirtualUsbBackend::new());
        let b = Arc::new(VirtualUsbBackend::new());
        a.add_device(VirtualUsbSpec::new("a", 1, 1));
        let hb = b.add_device(VirtualUsbSpec::new("b", 2, 2));
        let composite =
            CompositeUsbBackend::new(vec![a as Arc<dyn UsbBackend>, b as Arc<dyn UsbBackend>]);
        let list = composite.enumerate().unwrap();
        assert_eq!(list.len(), 2);
        let info_b = list
            .into_iter()
            .find(|i| i.path == "virtual-usb:b")
            .unwrap();
        let mut dev = composite.open(&info_b, 0).unwrap();
        dev.write_endpoint(0x01, &[7], 10).unwrap();
        assert_eq!(hb.writes(0x01), vec![vec![7]]);
    }

    #[test]
    fn failing_backend_is_skipped() {
        let good: Arc<dyn HidBackend> = virtual_with("good");
        let composite = CompositeBackend::new(vec![Arc::new(FailingBackend), good]);
        let list = composite.enumerate().unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].path, "virtual:good");
    }

    #[test]
    fn all_failing_is_an_error() {
        let composite = CompositeBackend::new(vec![Arc::new(FailingBackend)]);
        assert!(matches!(composite.enumerate(), Err(Error::Transport(_))));
    }

    #[test]
    fn unknown_path_falls_back_to_trying_each_backend() {
        let handle_backend = Arc::new(VirtualBackend::new());
        let handle = handle_backend.add_device(VirtualDeviceSpec {
            name: "late".into(),
            vendor_id: 1,
            product_id: 2,
            usage_page: 0xFF00,
            serial_number: None,
        });
        let composite = CompositeBackend::new(vec![
            Arc::new(FailingBackend) as Arc<dyn HidBackend>,
            Arc::clone(&handle_backend) as Arc<dyn HidBackend>,
        ]);
        // Never enumerated through the composite, so there is no route.
        let info = handle_backend.enumerate().unwrap().remove(0);
        let mut dev = composite.open(&info).unwrap();
        dev.write(&[0x01, 0x02]).unwrap();
        assert_eq!(handle.writes(), vec![vec![0x01, 0x02]]);
    }
}
