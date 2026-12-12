//! I2C backends: NVIDIA GPU I2C through NvAPI, and a virtual bus for tests and demos.

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::Mutex;
use zerorgb_core::transport::{I2cBackend, I2cBusInfo, I2cDevice};
use zerorgb_core::{Error, Result};
use zerorgb_nvapi_i2c::{Gpu, NvApi};

fn nv_err(e: zerorgb_nvapi_i2c::Error) -> Error {
    match e {
        zerorgb_nvapi_i2c::Error::InvalidArgument(m) => Error::InvalidArgument(m.into()),
        other => Error::Transport(other.to_string()),
    }
}

/// I2C buses of NVIDIA GPUs via `nvapi64.dll`.
///
/// Lists one bus per GPU: port [`zerorgb_nvapi_i2c::RGB_PORT`] (where board partners attach RGB
/// controllers). Other ports carry voltage regulators and are never exposed. Only GPUs whose PCI
/// ids can be read are listed, so manifests can always gate on them. NvAPI is loaded on the
/// first `enumerate`; a machine without an NVIDIA driver simply lists nothing.
pub struct NvapiI2cBackend {
    state: Mutex<NvState>,
}

#[derive(Default)]
struct NvState {
    api: Option<Arc<NvApi>>,
    /// Load failed (logged once); not retried.
    unavailable: bool,
    gpus: HashMap<String, Gpu>,
}

impl NvapiI2cBackend {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(NvState::default()),
        }
    }

    fn path(gpu: &Gpu, port: u8) -> String {
        format!("nvapi:gpu{}:port{port}", gpu.index)
    }
}

impl Default for NvapiI2cBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl I2cBackend for NvapiI2cBackend {
    fn name(&self) -> &str {
        "nvapi-i2c"
    }

    fn enumerate(&self) -> Result<Vec<I2cBusInfo>> {
        let mut st = self.state.lock();
        if st.unavailable {
            return Ok(Vec::new());
        }
        if st.api.is_none() {
            match NvApi::load() {
                Ok(api) => st.api = Some(Arc::new(api)),
                Err(e) => {
                    tracing::info!("NvAPI not available, no GPU I2C buses: {e}");
                    st.unavailable = true;
                    return Ok(Vec::new());
                }
            }
        }
        let api = st.api.clone().expect("loaded above");
        let gpus = api.gpus().map_err(nv_err)?;
        let port = zerorgb_nvapi_i2c::RGB_PORT;
        let mut out = Vec::new();
        st.gpus.clear();
        for gpu in gpus {
            let Ok(pci) = gpu.pci else { continue };
            let path = Self::path(&gpu, port);
            st.gpus.insert(path.clone(), gpu);
            out.push(I2cBusInfo {
                path,
                adapter: "nvapi".into(),
                port,
                vendor_id: pci.vendor,
                product_id: pci.device,
                subsystem_vendor_id: pci.subsys_vendor,
                subsystem_product_id: pci.subsys_device,
                product: None,
            });
        }
        Ok(out)
    }

    fn open(&self, info: &I2cBusInfo, address: u8) -> Result<Box<dyn I2cDevice>> {
        if address > 0x7F {
            return Err(Error::InvalidArgument(format!(
                "I2C address 0x{address:02X} is not 7-bit"
            )));
        }
        let st = self.state.lock();
        let (Some(api), Some(gpu)) = (st.api.clone(), st.gpus.get(&info.path).copied()) else {
            return Err(Error::NotFound(info.path.clone()));
        };
        Ok(Box::new(NvapiI2cDevice {
            api,
            gpu,
            info: info.clone(),
            address,
        }))
    }
}

struct NvapiI2cDevice {
    api: Arc<NvApi>,
    gpu: Gpu,
    info: I2cBusInfo,
    address: u8,
}

impl I2cDevice for NvapiI2cDevice {
    fn info(&self) -> &I2cBusInfo {
        &self.info
    }
    fn address(&self) -> u8 {
        self.address
    }
    fn write(&mut self, reg: Option<u8>, data: &[u8]) -> Result<()> {
        self.api
            .write(&self.gpu, self.info.port, self.address, reg, data)
            .map_err(nv_err)
    }
    fn read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> Result<()> {
        self.api
            .read(&self.gpu, self.info.port, self.address, reg, buf)
            .map_err(nv_err)
    }
}

// ---------------------------------------------------------------------------------------------
// Virtual
// ---------------------------------------------------------------------------------------------

/// Simulated slave(s) behind a virtual bus. `addr` is the 7-bit address of the transaction.
/// Returning an error simulates a NAK.
pub trait I2cSlave: Send {
    fn write(&mut self, addr: u8, reg: Option<u8>, data: &[u8]) -> Result<()>;
    fn read(&mut self, addr: u8, reg: Option<u8>, buf: &mut [u8]) -> Result<()>;
}

/// One logged transaction on a virtual bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum I2cTransfer {
    Write {
        addr: u8,
        reg: Option<u8>,
        data: Vec<u8>,
    },
    Read {
        addr: u8,
        reg: Option<u8>,
        len: usize,
    },
}

type SharedSlave = Arc<Mutex<dyn I2cSlave>>;

struct VirtualBus {
    info: I2cBusInfo,
    slave: SharedSlave,
    log: Arc<Mutex<Vec<I2cTransfer>>>,
}

/// Test / demo backend: buses backed by an [`I2cSlave`] simulator.
#[derive(Default)]
pub struct VirtualI2cBackend {
    buses: Mutex<Vec<VirtualBus>>,
}

/// Inspect the traffic of one virtual bus.
#[derive(Clone)]
pub struct VirtualI2cHandle {
    log: Arc<Mutex<Vec<I2cTransfer>>>,
}

impl VirtualI2cHandle {
    pub fn transfers(&self) -> Vec<I2cTransfer> {
        self.log.lock().clone()
    }
    pub fn clear(&self) {
        self.log.lock().clear();
    }
}

impl VirtualI2cBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a bus. `info.path` should start with `virtual-i2c:`.
    pub fn add_bus(&self, info: I2cBusInfo, slave: SharedSlave) -> VirtualI2cHandle {
        let log = Arc::new(Mutex::new(Vec::new()));
        self.buses.lock().push(VirtualBus {
            info,
            slave,
            log: log.clone(),
        });
        VirtualI2cHandle { log }
    }

    pub fn remove_bus(&self, path: &str) {
        self.buses.lock().retain(|b| b.info.path != path);
    }
}

impl I2cBackend for VirtualI2cBackend {
    fn name(&self) -> &str {
        "virtual-i2c"
    }
    fn enumerate(&self) -> Result<Vec<I2cBusInfo>> {
        Ok(self.buses.lock().iter().map(|b| b.info.clone()).collect())
    }
    fn open(&self, info: &I2cBusInfo, address: u8) -> Result<Box<dyn I2cDevice>> {
        if address > 0x7F {
            return Err(Error::InvalidArgument(format!(
                "I2C address 0x{address:02X} is not 7-bit"
            )));
        }
        let buses = self.buses.lock();
        let bus = buses
            .iter()
            .find(|b| b.info.path == info.path)
            .ok_or_else(|| Error::NotFound(info.path.clone()))?;
        Ok(Box::new(VirtualI2cDevice {
            info: bus.info.clone(),
            address,
            slave: bus.slave.clone(),
            log: bus.log.clone(),
        }))
    }
}

struct VirtualI2cDevice {
    info: I2cBusInfo,
    address: u8,
    slave: SharedSlave,
    log: Arc<Mutex<Vec<I2cTransfer>>>,
}

impl I2cDevice for VirtualI2cDevice {
    fn info(&self) -> &I2cBusInfo {
        &self.info
    }
    fn address(&self) -> u8 {
        self.address
    }
    fn write(&mut self, reg: Option<u8>, data: &[u8]) -> Result<()> {
        self.log.lock().push(I2cTransfer::Write {
            addr: self.address,
            reg,
            data: data.to_vec(),
        });
        self.slave.lock().write(self.address, reg, data)
    }
    fn read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> Result<()> {
        self.log.lock().push(I2cTransfer::Read {
            addr: self.address,
            reg,
            len: buf.len(),
        });
        let mut tmp = vec![0u8; buf.len()];
        self.slave.lock().read(self.address, reg, &mut tmp)?;
        buf.copy_from_slice(&tmp);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Echo(Vec<u8>);
    impl I2cSlave for Echo {
        fn write(&mut self, addr: u8, _reg: Option<u8>, data: &[u8]) -> Result<()> {
            if addr != 0x50 {
                return Err(Error::Transport("nak".into()));
            }
            self.0 = data.to_vec();
            Ok(())
        }
        fn read(&mut self, addr: u8, _reg: Option<u8>, buf: &mut [u8]) -> Result<()> {
            if addr != 0x50 {
                return Err(Error::Transport("nak".into()));
            }
            for (i, b) in buf.iter_mut().enumerate() {
                *b = self.0.get(i).copied().unwrap_or(0);
            }
            Ok(())
        }
    }

    fn bus() -> I2cBusInfo {
        I2cBusInfo {
            path: "virtual-i2c:a".into(),
            adapter: "virtual".into(),
            port: 1,
            vendor_id: 0x10DE,
            product_id: 1,
            subsystem_vendor_id: 2,
            subsystem_product_id: 3,
            product: None,
        }
    }

    #[test]
    fn virtual_bus_roundtrip_and_log() {
        let b = VirtualI2cBackend::new();
        let h = b.add_bus(bus(), Arc::new(Mutex::new(Echo(vec![]))));
        let info = b.enumerate().unwrap().remove(0);
        let mut d = b.open(&info, 0x50).unwrap();
        d.write(Some(1), &[9, 8]).unwrap();
        let mut buf = [0u8; 2];
        d.read(Some(1), &mut buf).unwrap();
        assert_eq!(buf, [9, 8]);
        assert_eq!(
            h.transfers(),
            vec![
                I2cTransfer::Write {
                    addr: 0x50,
                    reg: Some(1),
                    data: vec![9, 8]
                },
                I2cTransfer::Read {
                    addr: 0x50,
                    reg: Some(1),
                    len: 2
                },
            ]
        );
        let mut other = b.open(&info, 0x51).unwrap();
        let mut keep = [7u8; 1];
        assert!(other.read(None, &mut keep).is_err());
        assert_eq!(keep, [7], "failed read leaves the buffer untouched");
        assert!(b.open(&info, 0x80).is_err());
    }
}
