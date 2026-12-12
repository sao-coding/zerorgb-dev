//! Transport contracts. Implemented by `zerorgb-transport` (hidapi, nusb and virtual backends).
//! Plugins never see these traits directly; the plugin host wraps them with permission checks.
//!
//! Three transport kinds exist:
//! - **HID** ([`HidDevice`]): report-based, shared access, no driver install needed.
//! - **USB bulk** ([`UsbDevice`]): raw bulk/interrupt endpoints on an interface that is bound to
//!   WinUSB (vendor software such as L-Connect installs that binding). Access is exclusive:
//!   while another program holds the interface, `open` fails with `PermissionDenied`.
//! - **I2C** ([`I2cDevice`]): one 7-bit slave on a bus that a user-mode API exposes, e.g. the
//!   RGB port of an NVIDIA GPU through NvAPI. Enumeration lists *buses*, never addresses (there
//!   is no bus scan); the driver's manifest names the one slave address it may talk to, and the
//!   opened handle is bound to exactly that address.

use crate::Result;
use serde::{Deserialize, Serialize};

/// Enumeration result for one HID interface (one physical device may expose several).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HidDeviceInfo {
    /// Backend-specific path; unique per interface. Virtual devices use `"virtual:<name>"`.
    pub path: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub usage_page: u16,
    pub usage: u16,
    pub interface_number: i32,
    pub serial_number: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
}

/// An opened HID interface. All buffers include the report ID as byte 0
/// (use 0x00 for devices without numbered reports), matching hidapi semantics.
pub trait HidDevice: Send {
    fn info(&self) -> &HidDeviceInfo;
    /// Output report (interrupt OUT / SET_REPORT output). Returns bytes written.
    fn write(&mut self, data: &[u8]) -> Result<usize>;
    /// Feature report SET.
    fn send_feature_report(&mut self, data: &[u8]) -> Result<()>;
    /// Feature report GET. `buf[0]` must hold the report ID. Returns bytes read.
    fn get_feature_report(&mut self, buf: &mut [u8]) -> Result<usize>;
    /// Input report read with timeout in ms (0 = non-blocking). Returns 0 on timeout.
    fn read_timeout(&mut self, buf: &mut [u8], timeout_ms: i32) -> Result<usize>;
}

pub trait HidBackend: Send + Sync {
    fn name(&self) -> &str;
    fn enumerate(&self) -> Result<Vec<HidDeviceInfo>>;
    fn open(&self, info: &HidDeviceInfo) -> Result<Box<dyn HidDevice>>;
}

// ---------------------------------------------------------------------------------------------
// USB bulk
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsbTransferKind {
    Control,
    Isochronous,
    Bulk,
    Interrupt,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UsbEndpointInfo {
    /// Endpoint address including the direction bit (0x80 = IN).
    pub address: u8,
    pub kind: UsbTransferKind,
    pub max_packet_size: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UsbInterfaceInfo {
    pub number: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
    /// Endpoints of alternate setting 0.
    pub endpoints: Vec<UsbEndpointInfo>,
}

/// Enumeration result for one USB device (not one interface: the claim is per device and the
/// driver chooses the interface when opening).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UsbDeviceInfo {
    /// Backend-specific, unique and stable while the device stays plugged into the same port,
    /// e.g. `"usb:14-7-2"` (bus + port chain). Virtual devices use `"virtual-usb:<name>"`.
    pub path: String,
    pub vendor_id: u16,
    pub product_id: u16,
    pub serial_number: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    /// Hub port numbers from the root hub down to this device. Devices that share all but the
    /// last element sit on the same hub (used to pair companion devices such as TX/RX dongles).
    pub port_chain: Vec<u8>,
    /// OS driver bound to the device, if known (e.g. `"WINUSB"`, `"HidUsb"`). Only devices whose
    /// interface is bound to WinUSB (or libusb on other OSes) can be opened for bulk IO.
    pub driver: Option<String>,
    pub interfaces: Vec<UsbInterfaceInfo>,
}

/// An opened (claimed) USB interface. Endpoint addresses include the direction bit.
pub trait UsbDevice: Send {
    fn info(&self) -> &UsbDeviceInfo;
    /// Claimed interface number.
    fn interface_number(&self) -> u8;
    /// Bulk or interrupt OUT transfer. Returns bytes written. Timeout -> `Error::Timeout`.
    fn write_endpoint(&mut self, endpoint: u8, data: &[u8], timeout_ms: u32) -> Result<usize>;
    /// Bulk or interrupt IN transfer into `buf`. Returns bytes read; returns `Ok(0)` on timeout
    /// (same convention as [`HidDevice::read_timeout`]).
    fn read_endpoint(&mut self, endpoint: u8, buf: &mut [u8], timeout_ms: u32) -> Result<usize>;
}

pub trait UsbBackend: Send + Sync {
    fn name(&self) -> &str;
    fn enumerate(&self) -> Result<Vec<UsbDeviceInfo>>;
    /// Open the device and claim `interface`. Fails with `PermissionDenied` when another
    /// program already holds it.
    fn open(&self, info: &UsbDeviceInfo, interface: u8) -> Result<Box<dyn UsbDevice>>;
}

// ---------------------------------------------------------------------------------------------
// I2C
// ---------------------------------------------------------------------------------------------

/// Enumeration result for one I2C bus. Buses that belong to a PCI device (GPUs) carry its PCI
/// ids so manifests can gate on the exact board (vendor, device, subsystem vendor/device).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct I2cBusInfo {
    /// Backend-specific, unique, e.g. `"nvapi:gpu0:port1"`. Virtual buses use `"virtual-i2c:<name>"`.
    pub path: String,
    /// API that carries the traffic, e.g. `"nvapi"`.
    pub adapter: String,
    /// Adapter-specific port number on the owning device.
    pub port: u8,
    /// PCI vendor / device id of the owning device.
    pub vendor_id: u16,
    pub product_id: u16,
    /// PCI subsystem vendor / device id (identifies the board partner's card).
    pub subsystem_vendor_id: u16,
    pub subsystem_product_id: u16,
    /// Human-readable owner name, if the adapter reports one.
    pub product: Option<String>,
}

/// An opened I2C endpoint: one bus, bound to one 7-bit slave address chosen at `open`.
/// Every call is exactly one bus transaction; there are no retries.
pub trait I2cDevice: Send {
    fn info(&self) -> &I2cBusInfo;
    /// The 7-bit slave address this handle is bound to.
    fn address(&self) -> u8;
    /// START, address+W, `reg` (if any), `data`, STOP.
    fn write(&mut self, reg: Option<u8>, data: &[u8]) -> Result<()>;
    /// If `reg` is given: START, address+W, `reg`, repeated START. Then address+R, read
    /// `buf.len()` bytes, STOP. On error `buf` is left untouched.
    fn read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> Result<()>;
}

pub trait I2cBackend: Send + Sync {
    fn name(&self) -> &str;
    /// List buses. Must not issue any bus traffic.
    fn enumerate(&self) -> Result<Vec<I2cBusInfo>>;
    /// Bind `address` (7-bit) on the bus. Must not issue any bus traffic.
    fn open(&self, info: &I2cBusInfo, address: u8) -> Result<Box<dyn I2cDevice>>;
}

// ---------------------------------------------------------------------------------------------
// Transport-neutral views used by the driver contract
// ---------------------------------------------------------------------------------------------

/// One claimable endpoint as seen by driver factories.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "snake_case")]
pub enum TransportInfo {
    Hid(HidDeviceInfo),
    Usb(UsbDeviceInfo),
    I2c(I2cBusInfo),
}

impl TransportInfo {
    /// Unique claim key (the backend path).
    pub fn path(&self) -> &str {
        match self {
            TransportInfo::Hid(h) => &h.path,
            TransportInfo::Usb(u) => &u.path,
            TransportInfo::I2c(i) => &i.path,
        }
    }
    pub fn vendor_id(&self) -> u16 {
        match self {
            TransportInfo::Hid(h) => h.vendor_id,
            TransportInfo::Usb(u) => u.vendor_id,
            TransportInfo::I2c(i) => i.vendor_id,
        }
    }
    pub fn product_id(&self) -> u16 {
        match self {
            TransportInfo::Hid(h) => h.product_id,
            TransportInfo::Usb(u) => u.product_id,
            TransportInfo::I2c(i) => i.product_id,
        }
    }
    pub fn serial_number(&self) -> Option<&str> {
        match self {
            TransportInfo::Hid(h) => h.serial_number.as_deref(),
            TransportInfo::Usb(u) => u.serial_number.as_deref(),
            TransportInfo::I2c(_) => None,
        }
    }
    /// Product / owner name reported by the backend.
    pub fn product(&self) -> Option<&str> {
        match self {
            TransportInfo::Hid(h) => h.product.as_deref(),
            TransportInfo::Usb(u) => u.product.as_deref(),
            TransportInfo::I2c(i) => i.product.as_deref(),
        }
    }
}

/// An opened endpoint handed to a driver factory.
pub enum TransportHandle {
    Hid(Box<dyn HidDevice>),
    Usb(Box<dyn UsbDevice>),
    I2c(Box<dyn I2cDevice>),
}

impl std::fmt::Debug for TransportHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransportHandle::Hid(d) => write!(f, "TransportHandle::Hid({})", d.info().path),
            TransportHandle::Usb(d) => write!(f, "TransportHandle::Usb({})", d.info().path),
            TransportHandle::I2c(d) => write!(
                f,
                "TransportHandle::I2c({}@0x{:02X})",
                d.info().path,
                d.address()
            ),
        }
    }
}
