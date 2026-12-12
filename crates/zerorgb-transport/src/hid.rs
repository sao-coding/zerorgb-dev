use std::ffi::CString;

use parking_lot::Mutex;
use zerorgb_core::transport::{HidBackend, HidDevice, HidDeviceInfo};
use zerorgb_core::{Error, Result};

/// Real devices through the `hidapi` crate (windows-native backend).
pub struct HidApiBackend {
    // hidapi's context caches the device list and is not meant for concurrent
    // use, so every call goes through this lock.
    api: Mutex<hidapi::HidApi>,
}

impl HidApiBackend {
    pub fn new() -> Result<Self> {
        let api = hidapi::HidApi::new().map_err(|e| map_hid_error(&e))?;
        Ok(Self {
            api: Mutex::new(api),
        })
    }
}

impl HidBackend for HidApiBackend {
    fn name(&self) -> &str {
        "hidapi"
    }

    fn enumerate(&self) -> Result<Vec<HidDeviceInfo>> {
        let mut api = self.api.lock();
        api.refresh_devices().map_err(|e| map_hid_error(&e))?;
        Ok(api
            .device_list()
            .map(|d| HidDeviceInfo {
                path: d.path().to_string_lossy().into_owned(),
                vendor_id: d.vendor_id(),
                product_id: d.product_id(),
                usage_page: d.usage_page(),
                usage: d.usage(),
                interface_number: d.interface_number(),
                serial_number: d.serial_number().map(str::to_owned),
                manufacturer: d.manufacturer_string().map(str::to_owned),
                product: d.product_string().map(str::to_owned),
            })
            .collect())
    }

    fn open(&self, info: &HidDeviceInfo) -> Result<Box<dyn HidDevice>> {
        let path = CString::new(info.path.as_bytes())
            .map_err(|_| Error::InvalidArgument("device path contains a NUL byte".into()))?;
        let device = {
            let api = self.api.lock();
            api.open_path(&path).map_err(|e| map_hid_error(&e))?
        };
        Ok(Box::new(HidApiDevice {
            device,
            info: info.clone(),
        }))
    }
}

/// An opened hidapi interface. hidapi's `HidDevice` is `Send` but its methods take `&self`,
/// so no extra locking is needed here.
struct HidApiDevice {
    device: hidapi::HidDevice,
    info: HidDeviceInfo,
}

impl HidDevice for HidApiDevice {
    fn info(&self) -> &HidDeviceInfo {
        &self.info
    }

    fn write(&mut self, data: &[u8]) -> Result<usize> {
        self.device.write(data).map_err(|e| map_hid_error(&e))
    }

    fn send_feature_report(&mut self, data: &[u8]) -> Result<()> {
        self.device
            .send_feature_report(data)
            .map_err(|e| map_hid_error(&e))
    }

    fn get_feature_report(&mut self, buf: &mut [u8]) -> Result<usize> {
        self.device
            .get_feature_report(buf)
            .map_err(|e| map_hid_error(&e))
    }

    fn read_timeout(&mut self, buf: &mut [u8], timeout_ms: i32) -> Result<usize> {
        self.device
            .read_timeout(buf, timeout_ms)
            .map_err(|e| map_hid_error(&e))
    }
}

/// Maps a hidapi error onto the shared error type. Checks OS error codes first so localized
/// messages (e.g. non-English Windows) still report `Error::Disconnected`, then falls back to
/// best-effort keyword matching.
fn map_hid_error(err: &hidapi::HidError) -> Error {
    if let hidapi::HidError::IoError { error } = err {
        if error.kind() == std::io::ErrorKind::NotFound {
            return Error::Disconnected;
        }
        #[cfg(windows)]
        if matches!(
            error.raw_os_error(),
            Some(
                2      // ERROR_FILE_NOT_FOUND
                | 31   // ERROR_GEN_FAILURE
                | 433  // ERROR_NO_SUCH_DEVICE
                | 1167 // ERROR_DEVICE_NOT_CONNECTED
            )
        ) {
            return Error::Disconnected;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if matches!(
            error.raw_os_error(),
            Some(
                5    // EIO
                | 6  // ENXIO
                | 19 // ENODEV
            )
        ) {
            return Error::Disconnected;
        }
    }
    let msg = err.to_string();
    let lower = msg.to_ascii_lowercase();
    const GONE_HINTS: [&str; 5] = [
        "disconnect",
        "not connected",
        "no such device",
        "not functioning",
        "device not found",
    ];
    if GONE_HINTS.iter().any(|h| lower.contains(h)) {
        Error::Disconnected
    } else {
        Error::Transport(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_raw_os_disconnect_codes_map_regardless_of_locale() {
        for code in [1167, 31, 433, 2] {
            let err = hidapi::HidError::IoError {
                error: std::io::Error::from_raw_os_error(code),
            };
            assert!(
                matches!(map_hid_error(&err), Error::Disconnected),
                "os error {code} ({err}) should map to Error::Disconnected"
            );
        }
        // Non-disconnect OS error (ERROR_ACCESS_DENIED = 5) remains Transport.
        let denied = hidapi::HidError::IoError {
            error: std::io::Error::from_raw_os_error(5),
        };
        assert!(matches!(map_hid_error(&denied), Error::Transport(_)));
    }

    #[test]
    fn non_english_io_error_and_english_fallback_mapping() {
        let localized_not_found = hidapi::HidError::IoError {
            error: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "裝置未連線。 (os error 1167)",
            ),
        };
        assert!(matches!(
            map_hid_error(&localized_not_found),
            Error::Disconnected
        ));

        let localized_other = hidapi::HidError::IoError {
            error: std::io::Error::other("資料傳輸逾時"),
        };
        assert!(matches!(
            map_hid_error(&localized_other),
            Error::Transport(_)
        ));

        let hint = hidapi::HidError::HidApiError {
            message: "The device is not connected.".into(),
        };
        assert!(matches!(map_hid_error(&hint), Error::Disconnected));
    }
}
