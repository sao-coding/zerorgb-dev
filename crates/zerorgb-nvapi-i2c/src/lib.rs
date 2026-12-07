//! NVIDIA GPU I2C access through NvAPI, with SMBus-style helpers.
//!
//! Protocol source: `docs/protocols/ene-smbus-gpu.md` section 2 (clean-room spec) plus NVIDIA's
//! public NvAPI SDK (MIT): `NV_I2C_INFO_V3` layout, status codes and the
//! `NvAPI_EnumPhysicalGPUs` / `NvAPI_GPU_GetPCIIdentifiers` interface ids.
//!
//! Layers:
//! * [`NvApi`] (Windows only; a stub that always fails to load elsewhere) loads `nvapi64.dll`,
//!   initialises it, enumerates physical GPUs with their PCI ids and hands out
//!   [`NvI2cDevice`]s bound to (GPU, port, 7-bit slave address).
//! * [`I2cBus`] is the transport-neutral trait: two required raw transactions (one NvAPI call
//!   each) and the SMBus mapping of spec section 2.4 as provided methods. Device protocols
//!   (e.g. ENE) are written against this trait so they can be tested with a fake bus.
//!
//! Every raw transaction is exactly one NvAPI call. There are no retries, delays or bus scans;
//! all transfers through one [`NvApi`] are serialised by a mutex.

use std::fmt;

#[cfg(windows)]
mod nvapi;
#[cfg(not(windows))]
#[path = "stub.rs"]
mod nvapi;

pub use nvapi::{NvApi, NvI2cDevice};

/// The GPU I2C port on which ASUS/ENE RGB controllers sit (spec 2.2).
pub const RGB_PORT: u8 = 1;

/// Largest SMBus block payload (spec 2.4).
pub const SMBUS_BLOCK_MAX: usize = 32;

/// An NvAPI status code (`NvAPI_Status`); 0 is OK, everything else is an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NvStatus(pub i32);

impl NvStatus {
    /// Symbolic name from the public NvAPI SDK, if known.
    pub fn name(self) -> Option<&'static str> {
        Some(match self.0 {
            0 => "NVAPI_OK",
            -1 => "NVAPI_ERROR",
            -2 => "NVAPI_LIBRARY_NOT_FOUND",
            -3 => "NVAPI_NO_IMPLEMENTATION",
            -4 => "NVAPI_API_NOT_INITIALIZED",
            -5 => "NVAPI_INVALID_ARGUMENT",
            -6 => "NVAPI_NVIDIA_DEVICE_NOT_FOUND",
            -7 => "NVAPI_END_ENUMERATION",
            -8 => "NVAPI_INVALID_HANDLE",
            -9 => "NVAPI_INCOMPATIBLE_STRUCT_VERSION",
            -10 => "NVAPI_HANDLE_INVALIDATED",
            -14 => "NVAPI_INVALID_POINTER",
            -101 => "NVAPI_EXPECTED_PHYSICAL_GPU_HANDLE",
            -104 => "NVAPI_NOT_SUPPORTED",
            -105 => "NVAPI_PORTID_NOT_FOUND",
            -108 => "NVAPI_DEVICE_BUSY",
            -116 => "NVAPI_ARGUMENT_EXCEED_MAX_SIZE",
            -134 => "NVAPI_INVALID_CALL",
            -136 => "NVAPI_FUNCTION_NOT_FOUND",
            -137 => "NVAPI_INVALID_USER_PRIVILEGE",
            _ => return None,
        })
    }
}

impl fmt::Display for NvStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.name() {
            Some(n) => write!(f, "{n} ({})", self.0),
            None => write!(f, "NvAPI status {}", self.0),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("cannot load {library}: {reason}")]
    LibraryLoad {
        library: &'static str,
        reason: String,
    },
    #[error("NvAPI interface 0x{id:08X} ({name}) is not provided by this driver")]
    MissingFunction { id: u32, name: &'static str },
    #[error("{call} failed: {status}")]
    Nv {
        call: &'static str,
        status: NvStatus,
    },
    #[error("invalid argument: {0}")]
    InvalidArgument(&'static str),
    #[error("refused by guard: {0}")]
    Refused(String),
    #[error("NvAPI I2C is only available on Windows")]
    Unsupported,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// PCI identity of a GPU, decoded as in spec 2.1 step 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PciIds {
    pub vendor: u16,
    pub device: u16,
    pub subsys_vendor: u16,
    pub subsys_device: u16,
    pub revision: u32,
}

impl PciIds {
    /// Decode the raw `NvAPI_GPU_GetPCIIdentifiers` outputs: vendor/subsystem vendor are the
    /// low 16 bits, device/subsystem device the high 16 bits.
    pub fn from_raw(device_id: u32, subsystem_id: u32, revision_id: u32) -> Self {
        Self {
            vendor: device_id as u16,
            device: (device_id >> 16) as u16,
            subsys_vendor: subsystem_id as u16,
            subsys_device: (subsystem_id >> 16) as u16,
            revision: revision_id,
        }
    }
}

impl fmt::Display for PciIds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:04X}:{:04X} subsystem {:04X}:{:04X} rev {:02X}",
            self.vendor, self.device, self.subsys_vendor, self.subsys_device, self.revision
        )
    }
}

/// One physical NVIDIA GPU as reported by NvAPI.
#[derive(Debug, Clone, Copy)]
pub struct Gpu {
    /// Position in the `NvAPI_EnumPhysicalGPUs` result.
    pub index: usize,
    /// PCI ids, or the status of the failed `NvAPI_GPU_GetPCIIdentifiers` call.
    pub pci: std::result::Result<PciIds, NvStatus>,
    /// Opaque `NvPhysicalGpuHandle`, stored as an address.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) handle: usize,
}

/// A raw I2C endpoint (one slave on one bus) plus the SMBus mapping of spec section 2.4.
///
/// The two required methods are each exactly one bus transaction (one NvAPI call). The provided
/// methods never issue more than one transaction either.
pub trait I2cBus {
    /// Write transaction: START, address+W, `reg` (if any), `data`, STOP.
    fn i2c_write(&mut self, reg: Option<u8>, data: &[u8]) -> Result<()>;

    /// Read transaction: if `reg` is given, START, address+W, `reg`, repeated START;
    /// then address+R and `buf.len()` bytes, STOP.
    fn i2c_read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> Result<()>;

    /// SMBus "read byte" (no command byte).
    fn read_byte(&mut self) -> Result<u8> {
        let mut b = [0u8];
        self.i2c_read(None, &mut b)?;
        Ok(b[0])
    }

    /// SMBus "read byte data".
    fn read_byte_data(&mut self, cmd: u8) -> Result<u8> {
        let mut b = [0u8];
        self.i2c_read(Some(cmd), &mut b)?;
        Ok(b[0])
    }

    /// SMBus "write byte data".
    fn write_byte_data(&mut self, cmd: u8, value: u8) -> Result<()> {
        self.i2c_write(Some(cmd), &[value])
    }

    /// SMBus "write word data": low byte first on the wire.
    fn write_word_data(&mut self, cmd: u8, word: u16) -> Result<()> {
        self.i2c_write(Some(cmd), &word.to_le_bytes())
    }

    /// SMBus "write block data": a length byte followed by the payload (at most 32 bytes;
    /// longer payloads are rejected rather than truncated).
    fn write_block_data(&mut self, cmd: u8, payload: &[u8]) -> Result<()> {
        if payload.len() > SMBUS_BLOCK_MAX {
            return Err(Error::InvalidArgument(
                "SMBus block payload longer than 32 bytes",
            ));
        }
        let mut buf = Vec::with_capacity(payload.len() + 1);
        buf.push(payload.len() as u8);
        buf.extend_from_slice(payload);
        self.i2c_write(Some(cmd), &buf)
    }
}

impl<B: I2cBus + ?Sized> I2cBus for &mut B {
    fn i2c_write(&mut self, reg: Option<u8>, data: &[u8]) -> Result<()> {
        (**self).i2c_write(reg, data)
    }
    fn i2c_read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> Result<()> {
        (**self).i2c_read(reg, buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Rec(Vec<(bool, Option<u8>, Vec<u8>)>);
    impl I2cBus for Rec {
        fn i2c_write(&mut self, reg: Option<u8>, data: &[u8]) -> Result<()> {
            self.0.push((true, reg, data.to_vec()));
            Ok(())
        }
        fn i2c_read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> Result<()> {
            buf.fill(0x5A);
            self.0.push((false, reg, vec![0; buf.len()]));
            Ok(())
        }
    }

    #[test]
    fn pci_decode() {
        let ids = PciIds::from_raw(0x2C05_10DE, 0x8A37_1043, 0xA1);
        assert_eq!(
            (ids.vendor, ids.device, ids.subsys_vendor, ids.subsys_device),
            (0x10DE, 0x2C05, 0x1043, 0x8A37)
        );
    }

    #[test]
    fn smbus_mapping() {
        let mut r = Rec::default();
        assert_eq!(r.read_byte().unwrap(), 0x5A);
        r.read_byte_data(0x81).unwrap();
        r.write_byte_data(0x01, 0x07).unwrap();
        r.write_word_data(0x00, 0x2080).unwrap();
        r.write_block_data(0x03, &[1, 2, 3]).unwrap();
        assert!(r.write_block_data(0x03, &[0; 33]).is_err());
        assert_eq!(
            r.0,
            vec![
                (false, None, vec![0]),
                (false, Some(0x81), vec![0]),
                (true, Some(0x01), vec![0x07]),
                (true, Some(0x00), vec![0x80, 0x20]),
                (true, Some(0x03), vec![3, 1, 2, 3]),
            ]
        );
    }

    #[test]
    fn status_display() {
        assert_eq!(NvStatus(-104).to_string(), "NVAPI_NOT_SUPPORTED (-104)");
        assert_eq!(NvStatus(-9999).to_string(), "NvAPI status -9999");
    }
}
