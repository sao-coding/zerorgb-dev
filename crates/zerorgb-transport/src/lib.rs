//! Transport backends: HID (hidapi, virtual), USB bulk (nusb, virtual) and I2C (NvAPI, virtual).

pub mod composite;
pub mod hid;
pub mod i2c;
pub mod usb;
pub mod virtual_dev;
pub mod virtual_usb;

pub use composite::{CompositeBackend, CompositeUsbBackend};
pub use hid::HidApiBackend;
pub use i2c::{I2cSlave, I2cTransfer, NvapiI2cBackend, VirtualI2cBackend, VirtualI2cHandle};
pub use usb::NusbBackend;
pub use virtual_dev::{VirtualBackend, VirtualDeviceSpec, VirtualHandle};
pub use virtual_usb::{VirtualUsbBackend, VirtualUsbHandle, VirtualUsbSpec};
