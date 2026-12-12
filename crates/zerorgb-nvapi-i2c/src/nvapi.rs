//! Windows backend: `nvapi64.dll` via `libloading` + `nvapi_QueryInterface`.

use std::ffi::c_void;
use std::sync::Mutex;

use libloading::Library;

use crate::{Error, Gpu, I2cBus, NvStatus, PciIds, Result};

#[cfg(target_pointer_width = "64")]
const LIBRARY: &str = "nvapi64.dll";
#[cfg(target_pointer_width = "32")]
const LIBRARY: &str = "nvapi.dll";

// Interface ids (spec 2.1; EnumPhysicalGPUs from NVIDIA's public nvapi_interface.h).
const ID_INITIALIZE: u32 = 0x0150_E828;
const ID_UNLOAD: u32 = 0xD22B_DD7E;
const ID_ENUM_PHYSICAL_GPUS: u32 = 0xE5AC_921F;
const ID_GET_PCI_IDENTIFIERS: u32 = 0x2DDF_B66E;
const ID_I2C_WRITE_EX: u32 = 0x283A_C65A;
const ID_I2C_READ_EX: u32 = 0x4D7B_0709;

const NVAPI_MAX_PHYSICAL_GPUS: usize = 64;
const NVAPI_I2C_SPEED_DEPRECATED: u32 = 0xFFFF;
const NVAPI_I2C_SPEED_DEFAULT: u32 = 0;

/// `NV_I2C_INFO_V3` exactly as in NVIDIA's public `nvapi.h` (spec 2.3).
#[repr(C)]
struct NvI2cInfoV3 {
    version: u32,
    display_mask: u32,
    is_ddc_port: u8,
    i2c_dev_address: u8,
    reg_address: *mut u8,
    reg_addr_size: u32,
    data: *mut u8,
    cb_size: u32,
    i2c_speed: u32,
    i2c_speed_khz: u32,
    port_id: u8,
    is_port_id_set: u32,
}

const NV_I2C_INFO_VER3: u32 = (3 << 16) | std::mem::size_of::<NvI2cInfoV3>() as u32;

// Layout check against the official header (64-bit: 64 bytes, version 0x00030040).
#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::{offset_of, size_of};
    assert!(size_of::<NvI2cInfoV3>() == 64);
    assert!(NV_I2C_INFO_VER3 == 0x0003_0040);
    assert!(offset_of!(NvI2cInfoV3, is_ddc_port) == 8);
    assert!(offset_of!(NvI2cInfoV3, i2c_dev_address) == 9);
    assert!(offset_of!(NvI2cInfoV3, reg_address) == 16);
    assert!(offset_of!(NvI2cInfoV3, reg_addr_size) == 24);
    assert!(offset_of!(NvI2cInfoV3, data) == 32);
    assert!(offset_of!(NvI2cInfoV3, cb_size) == 40);
    assert!(offset_of!(NvI2cInfoV3, i2c_speed) == 44);
    assert!(offset_of!(NvI2cInfoV3, i2c_speed_khz) == 48);
    assert!(offset_of!(NvI2cInfoV3, port_id) == 52);
    assert!(offset_of!(NvI2cInfoV3, is_port_id_set) == 56);
};

type QueryInterfaceFn = unsafe extern "C" fn(u32) -> *mut c_void;
type InitializeFn = unsafe extern "C" fn() -> i32;
type UnloadFn = unsafe extern "C" fn() -> i32;
type EnumPhysicalGpusFn = unsafe extern "C" fn(*mut *mut c_void, *mut u32) -> i32;
type GetPciIdentifiersFn =
    unsafe extern "C" fn(*mut c_void, *mut u32, *mut u32, *mut u32, *mut u32) -> i32;
type I2cExFn = unsafe extern "C" fn(*mut c_void, *mut NvI2cInfoV3, *mut u32) -> i32;

/// A loaded and initialised NvAPI. Dropping it calls `NvAPI_Unload`.
pub struct NvApi {
    unload: UnloadFn,
    enum_gpus: EnumPhysicalGpusFn,
    pci_ids: GetPciIdentifiersFn,
    i2c_read: I2cExFn,
    i2c_write: I2cExFn,
    /// Serialises every call into the driver made through this value.
    lock: Mutex<()>,
    _lib: Library,
}

// SAFETY: the fields are plain function pointers into a DLL that stays loaded for the lifetime of
// `self`; all calls into the DLL made through `NvApi` are serialised by `lock`.
unsafe impl Send for NvApi {}
unsafe impl Sync for NvApi {}

impl NvApi {
    /// Load the driver DLL, resolve the needed interfaces and call `NvAPI_Initialize`.
    /// Issues no I2C traffic.
    pub fn load() -> Result<Self> {
        // SAFETY: loading NVIDIA's user-mode driver DLL; its DllMain has no preconditions.
        let lib = unsafe { Library::new(LIBRARY) }.map_err(|e| Error::LibraryLoad {
            library: LIBRARY,
            reason: e.to_string(),
        })?;
        // SAFETY: `nvapi_QueryInterface` has this signature in every NvAPI release.
        let qi: QueryInterfaceFn = unsafe {
            *lib.get::<QueryInterfaceFn>(b"nvapi_QueryInterface\0")
                .map_err(|e| Error::LibraryLoad {
                    library: LIBRARY,
                    reason: format!("nvapi_QueryInterface not exported: {e}"),
                })?
        };
        let resolve = |id: u32, name: &'static str| -> Result<*mut c_void> {
            // SAFETY: the resolver takes any id and returns null for unknown ones.
            let p = unsafe { qi(id) };
            if p.is_null() {
                Err(Error::MissingFunction { id, name })
            } else {
                Ok(p)
            }
        };
        // SAFETY: each pointer is transmuted to the signature documented for its id.
        let (init, unload, enum_gpus, pci_ids, i2c_read, i2c_write) = unsafe {
            (
                std::mem::transmute::<*mut c_void, InitializeFn>(resolve(
                    ID_INITIALIZE,
                    "NvAPI_Initialize",
                )?),
                std::mem::transmute::<*mut c_void, UnloadFn>(resolve(ID_UNLOAD, "NvAPI_Unload")?),
                std::mem::transmute::<*mut c_void, EnumPhysicalGpusFn>(resolve(
                    ID_ENUM_PHYSICAL_GPUS,
                    "NvAPI_EnumPhysicalGPUs",
                )?),
                std::mem::transmute::<*mut c_void, GetPciIdentifiersFn>(resolve(
                    ID_GET_PCI_IDENTIFIERS,
                    "NvAPI_GPU_GetPCIIdentifiers",
                )?),
                std::mem::transmute::<*mut c_void, I2cExFn>(resolve(
                    ID_I2C_READ_EX,
                    "NvAPI_I2CReadEx",
                )?),
                std::mem::transmute::<*mut c_void, I2cExFn>(resolve(
                    ID_I2C_WRITE_EX,
                    "NvAPI_I2CWriteEx",
                )?),
            )
        };
        // SAFETY: no arguments.
        let rc = unsafe { init() };
        if rc != 0 {
            return Err(Error::Nv {
                call: "NvAPI_Initialize",
                status: NvStatus(rc),
            });
        }
        Ok(Self {
            unload,
            enum_gpus,
            pci_ids,
            i2c_read,
            i2c_write,
            lock: Mutex::new(()),
            _lib: lib,
        })
    }

    fn guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Enumerate physical GPUs and query each one's PCI ids. Issues no I2C traffic.
    pub fn gpus(&self) -> Result<Vec<Gpu>> {
        let _g = self.guard();
        let mut handles = [std::ptr::null_mut::<c_void>(); NVAPI_MAX_PHYSICAL_GPUS];
        let mut count = 0u32;
        // SAFETY: the buffer holds NVAPI_MAX_PHYSICAL_GPUS handles as the API requires.
        let rc = unsafe { (self.enum_gpus)(handles.as_mut_ptr(), &mut count) };
        if rc != 0 {
            return Err(Error::Nv {
                call: "NvAPI_EnumPhysicalGPUs",
                status: NvStatus(rc),
            });
        }
        let count = (count as usize).min(NVAPI_MAX_PHYSICAL_GPUS);
        Ok(handles[..count]
            .iter()
            .enumerate()
            .map(|(index, &h)| {
                let (mut dev, mut sub, mut rev, mut ext) = (0u32, 0u32, 0u32, 0u32);
                // SAFETY: `h` came from EnumPhysicalGPUs; all out-pointers are valid.
                let rc = unsafe { (self.pci_ids)(h, &mut dev, &mut sub, &mut rev, &mut ext) };
                let pci = if rc == 0 {
                    Ok(PciIds::from_raw(dev, sub, rev))
                } else {
                    Err(NvStatus(rc))
                };
                Gpu {
                    index,
                    pci,
                    handle: h as usize,
                }
            })
            .collect())
    }

    /// Bind an I2C endpoint: `gpu`, GPU I2C `port`, 7-bit slave `address`. Issues no traffic.
    pub fn device(&self, gpu: &Gpu, port: u8, address: u8) -> Result<NvI2cDevice<'_>> {
        if address > 0x7F {
            return Err(Error::InvalidArgument("I2C address must be 7-bit"));
        }
        Ok(NvI2cDevice {
            api: self,
            gpu: *gpu,
            port,
            address,
        })
    }

    /// One write transaction to (`gpu`, `port`, 7-bit `address`). Exactly one NvAPI call.
    pub fn write(
        &self,
        gpu: &Gpu,
        port: u8,
        address: u8,
        reg: Option<u8>,
        data: &[u8],
    ) -> Result<()> {
        if address > 0x7F {
            return Err(Error::InvalidArgument("I2C address must be 7-bit"));
        }
        // Copy so the driver never receives a pointer derived from a shared reference.
        let mut buf = data.to_vec();
        self.transfer(
            true,
            gpu.handle,
            port,
            address,
            reg,
            buf.as_mut_ptr(),
            buf.len(),
        )
    }

    /// One read transaction from (`gpu`, `port`, 7-bit `address`). Exactly one NvAPI call.
    /// On error `buf` is left untouched.
    pub fn read(
        &self,
        gpu: &Gpu,
        port: u8,
        address: u8,
        reg: Option<u8>,
        buf: &mut [u8],
    ) -> Result<()> {
        if address > 0x7F {
            return Err(Error::InvalidArgument("I2C address must be 7-bit"));
        }
        let mut tmp = vec![0u8; buf.len()];
        self.transfer(
            false,
            gpu.handle,
            port,
            address,
            reg,
            tmp.as_mut_ptr(),
            tmp.len(),
        )?;
        buf.copy_from_slice(&tmp);
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn transfer(
        &self,
        write: bool,
        gpu: usize,
        port: u8,
        address: u8,
        reg: Option<u8>,
        data: *mut u8,
        len: usize,
    ) -> Result<()> {
        let cb_size =
            u32::try_from(len).map_err(|_| Error::InvalidArgument("I2C transfer too long"))?;
        let mut reg_byte = reg.unwrap_or(0);
        let mut info = NvI2cInfoV3 {
            version: NV_I2C_INFO_VER3,
            display_mask: 0,
            is_ddc_port: 0,
            i2c_dev_address: address << 1,
            reg_address: if reg.is_some() {
                &mut reg_byte
            } else {
                std::ptr::null_mut()
            },
            reg_addr_size: u32::from(reg.is_some()),
            data,
            cb_size,
            i2c_speed: NVAPI_I2C_SPEED_DEPRECATED,
            i2c_speed_khz: NVAPI_I2C_SPEED_DEFAULT,
            port_id: port,
            is_port_id_set: 1,
        };
        let mut unknown = 0u32;
        let (f, call) = if write {
            (self.i2c_write, "NvAPI_I2CWriteEx")
        } else {
            (self.i2c_read, "NvAPI_I2CReadEx")
        };
        let _g = self.guard();
        // SAFETY: `info` and the buffers it points to outlive the call; handle from enumeration.
        let rc = unsafe { f(gpu as *mut c_void, &mut info, &mut unknown) };
        if rc == 0 {
            Ok(())
        } else {
            Err(Error::Nv {
                call,
                status: NvStatus(rc),
            })
        }
    }
}

impl Drop for NvApi {
    fn drop(&mut self) {
        let _g = self.guard();
        // SAFETY: pairs with the successful NvAPI_Initialize in `load`.
        unsafe { (self.unload)() };
    }
}

/// One I2C slave on one GPU port. Each [`I2cBus`] transaction is one NvAPI call.
pub struct NvI2cDevice<'a> {
    api: &'a NvApi,
    gpu: Gpu,
    port: u8,
    address: u8,
}

impl NvI2cDevice<'_> {
    pub fn port(&self) -> u8 {
        self.port
    }
    pub fn address(&self) -> u8 {
        self.address
    }
}

impl I2cBus for NvI2cDevice<'_> {
    fn i2c_write(&mut self, reg: Option<u8>, data: &[u8]) -> Result<()> {
        self.api
            .write(&self.gpu, self.port, self.address, reg, data)
    }

    fn i2c_read(&mut self, reg: Option<u8>, buf: &mut [u8]) -> Result<()> {
        self.api.read(&self.gpu, self.port, self.address, reg, buf)
    }
}
