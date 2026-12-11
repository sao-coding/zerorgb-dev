//! Transport backends: HID (hidapi, virtual), USB bulk (nusb, virtual), I2C (NvAPI, virtual),
//! and SMBus (PawnIO, virtual).

pub mod composite;
pub mod hid;
pub mod i2c;
pub mod pawnio;
pub mod smbus;
pub mod usb;
pub mod virtual_dev;
pub mod virtual_usb;

pub use composite::{CompositeBackend, CompositeUsbBackend};
pub use hid::HidApiBackend;
pub use i2c::{I2cSlave, I2cTransfer, NvapiI2cBackend, VirtualI2cBackend, VirtualI2cHandle};
pub use pawnio::PawnioSmbusBackend;
pub use smbus::{
    check_smbus_addr, parse_smbios_type17, read_smbios_dimms, SmbiosDimmInfo, SmbusBackend,
    SmbusBus, SmbusBusInfo, SmbusSlave, SmbusTransfer, VirtualSmbusBackend, VirtualSmbusBus,
    SMBUS_BLOCK_MAX,
};
pub use usb::NusbBackend;
pub use virtual_dev::{VirtualBackend, VirtualDeviceSpec, VirtualHandle};
pub use virtual_usb::{VirtualUsbBackend, VirtualUsbHandle, VirtualUsbSpec};
