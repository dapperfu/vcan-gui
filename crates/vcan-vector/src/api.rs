//! Purpose: The calls into Vector's library.
//! Rationale: A port is opened without the right to configure the channel, so CANape keeps control of it.
//! Constraints: Whether the library allows concurrent calls on one port is not known, so they take turns.
//! Reference: plans/20261227_213230_vector-virtual-channel-link.md

use std::{
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    path::Path,
    ptr,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use libloading::Library;
use vcan_core::CanFrame;

use crate::{
    Channel, LONGEST_WAIT, Received, VectorError,
    event::{RxEvent, TxEvent},
    locate,
};

const SUCCESS: i16 = 0;
const QUEUE_IS_EMPTY: i16 = 10;
const BUS_CAN: c_uint = 1;
/// The interface version with CAN FD events. It carries Classical CAN too.
const INTERFACE_V4: c_uint = 4;
/// The largest receive queue for this interface version.
const RX_QUEUE: c_uint = 1 << 19;
const HARDWARE_VIRTUAL: u8 = 1;
const FD_CAPABLE: u32 = 1 << 31 | 1 << 29;
/// Bus capability: the channel can be used for CAN.
const CAN_COMPATIBLE: u32 = 1;

/// Layout of `XLdriverConfig`: a header, then packed channel records.
const CONFIG_BYTES: usize = 1 << 16;
const CONFIG_COUNT: usize = 4;
const CONFIG_HEADER: usize = 48;
const RECORD: usize = 227;
const MAX_CHANNELS: usize = 64;
const RECORD_NAME: usize = 32;
const RECORD_HARDWARE: usize = 32;
const RECORD_MASK: usize = 42;
const RECORD_CAPABILITIES: usize = 50;
const RECORD_BUS: usize = 54;

type PortHandle = i32;
type Plain = unsafe extern "system" fn() -> i16;

/// The functions stay valid as long as `_library` is loaded.
struct Api {
    close_driver: Plain,
    error_string: unsafe extern "system" fn(i16) -> *const c_char,
    driver_config: unsafe extern "system" fn(*mut c_void) -> i16,
    open_port: unsafe extern "system" fn(
        *mut PortHandle,
        *mut c_char,
        u64,
        *mut u64,
        c_uint,
        c_uint,
        c_uint,
    ) -> i16,
    close_port: unsafe extern "system" fn(PortHandle) -> i16,
    set_notification: unsafe extern "system" fn(PortHandle, *mut *mut c_void, c_int) -> i16,
    activate: unsafe extern "system" fn(PortHandle, u64, c_uint, c_uint) -> i16,
    deactivate: unsafe extern "system" fn(PortHandle, u64) -> i16,
    receive: unsafe extern "system" fn(PortHandle, *mut RxEvent) -> i16,
    transmit: unsafe extern "system" fn(PortHandle, u64, c_uint, *mut c_uint, *mut TxEvent) -> i16,
    _library: Library,
}

impl Api {
    fn load(path: &Path) -> Result<Self, VectorError> {
        let failed = |cause| VectorError::Load {
            path: path.to_owned(),
            cause,
        };
        // SAFETY: The file is Vector's library, chosen by the user or found in an installation folder.
        let library = unsafe { open_library(path) }.map_err(failed)?;
        macro_rules! function {
            ($name:literal) => {
                // SAFETY: The field's type is the signature that Vector documents for this name.
                *unsafe { library.get($name) }.map_err(failed)?
            };
        }
        let open_driver: Plain = function!(b"xlOpenDriver\0");
        let api = Self {
            close_driver: function!(b"xlCloseDriver\0"),
            error_string: function!(b"xlGetErrorString\0"),
            driver_config: function!(b"xlGetDriverConfig\0"),
            open_port: function!(b"xlOpenPort\0"),
            close_port: function!(b"xlClosePort\0"),
            set_notification: function!(b"xlSetNotification\0"),
            activate: function!(b"xlActivateChannel\0"),
            deactivate: function!(b"xlDeactivateChannel\0"),
            receive: function!(b"xlCanReceive\0"),
            transmit: function!(b"xlCanTransmitEx\0"),
            _library: library,
        };
        // SAFETY: Takes no arguments. If it fails, dropping `api` closes a driver that is not open, which is reported and ignored.
        let status = unsafe { open_driver() };
        api.check("xlOpenDriver", status)?;
        Ok(api)
    }

    fn check(&self, call: &'static str, status: i16) -> Result<(), VectorError> {
        if status == SUCCESS {
            return Ok(());
        }
        // SAFETY: The library returns a static, terminated string for any status, or null.
        let text = unsafe {
            let text = (self.error_string)(status);
            if text.is_null() {
                "unknown error".to_owned()
            } else {
                CStr::from_ptr(text).to_string_lossy().into_owned()
            }
        };
        Err(VectorError::Call { call, status, text })
    }
}

impl Drop for Api {
    fn drop(&mut self) {
        // SAFETY: Every port holds a reference to `self`, so all are closed.
        unsafe { (self.close_driver)() };
    }
}

/// # Safety
/// The library's start-up code runs in this process.
#[cfg(windows)]
unsafe fn open_library(path: &Path) -> Result<Library, libloading::Error> {
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library as Windows,
    };
    // These flags need an absolute path. Without one, loading fails.
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let flags = LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS;
    // SAFETY: Passed on to the caller.
    unsafe { Windows::load_with_flags(path, flags) }.map(Library::from)
}

/// # Safety
/// The library's start-up code runs in this process.
#[cfg(not(windows))]
unsafe fn open_library(path: &Path) -> Result<Library, libloading::Error> {
    // SAFETY: Passed on to the caller.
    unsafe { Library::new(path) }
}

/// Vector's driver, open until this and all its ports are dropped.
#[derive(Clone)]
pub struct Driver(Arc<Api>);

impl Driver {
    /// Loads the library at `path`, or an installed one.
    pub fn open(path: Option<&Path>) -> Result<Self, VectorError> {
        let path = match path {
            Some(path) => path.to_owned(),
            None => locate::library().ok_or(VectorError::NotInstalled)?,
        };
        Ok(Self(Arc::new(Api::load(&path)?)))
    }

    /// The channels that can be used for CAN.
    pub fn channels(&self) -> Result<Vec<Channel>, VectorError> {
        // 64-bit elements give the buffer the alignment of the structure.
        let mut buffer = vec![0u64; CONFIG_BYTES / 8];
        // SAFETY: The buffer is several times larger than the structure.
        let status = unsafe { (self.0.driver_config)(buffer.as_mut_ptr().cast()) };
        self.0.check("xlGetDriverConfig", status)?;
        let bytes: Vec<u8> = buffer.iter().flat_map(|word| word.to_ne_bytes()).collect();
        Ok(parse_config(&bytes))
    }

    /// Joins a channel, beside other programs that use it.
    pub fn join(&self, number: u8) -> Result<Port, VectorError> {
        let mask = self
            .channels()?
            .into_iter()
            .find(|channel| channel.number == number)
            .ok_or(VectorError::NoChannel(number))?
            .mask;
        let api = &self.0;
        let mut handle = -1;
        // Zero asks for no right to configure the channel.
        let mut permission = 0;
        let mut name = [0; 32];
        for (target, source) in name.iter_mut().zip(b"vcan-rs") {
            *target = *source as c_char;
        }
        // SAFETY: All pointers are valid for the call, and the name is terminated.
        let status = unsafe {
            (api.open_port)(
                &mut handle,
                name.as_mut_ptr(),
                mask,
                &mut permission,
                RX_QUEUE,
                INTERFACE_V4,
                BUS_CAN,
            )
        };
        api.check("xlOpenPort", status)?;
        // From here on, dropping the port closes the handle.
        let mut port = Port {
            api: api.clone(),
            handle,
            mask,
            arrived: Arrival(ptr::null_mut()),
            overrun: Mutex::new(false),
        };
        // SAFETY: The port is open. The library writes one handle.
        let status = unsafe { (api.set_notification)(handle, &mut port.arrived.0, 1) };
        api.check("xlSetNotification", status)?;
        // SAFETY: The port is open.
        let status = unsafe { (api.activate)(handle, mask, BUS_CAN, 0) };
        api.check("xlActivateChannel", status)?;
        Ok(port)
    }
}

fn parse_config(bytes: &[u8]) -> Vec<Channel> {
    let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
    let count = (word(CONFIG_COUNT) as usize).min(MAX_CHANNELS);
    (0..count)
        .filter_map(|index| {
            let record = CONFIG_HEADER + index * RECORD;
            if word(record + RECORD_BUS) & CAN_COMPATIBLE == 0 {
                return None;
            }
            let name = &bytes[record..record + RECORD_NAME];
            let end = name
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(name.len());
            let mask = record + RECORD_MASK;
            Some(Channel {
                number: index as u8 + 1,
                name: String::from_utf8_lossy(&name[..end]).into_owned(),
                is_virtual: bytes[record + RECORD_HARDWARE] == HARDWARE_VIRTUAL,
                fd: word(record + RECORD_CAPABILITIES) & FD_CAPABLE != 0,
                mask: u64::from_le_bytes(bytes[mask..mask + 8].try_into().unwrap()),
            })
        })
        .collect()
}

/// The event that Vector's library sets when frames arrive.
struct Arrival(*mut c_void);

// SAFETY: Windows event handles may be used from any thread.
unsafe impl Send for Arrival {}
// SAFETY: As above.
unsafe impl Sync for Arrival {}

impl Arrival {
    #[cfg(windows)]
    fn wait(&self, longest: Duration) {
        let millis = longest.min(LONGEST_WAIT).as_millis() as u32;
        // SAFETY: The handle stays valid while the port is open. A failure ends the wait early, which is harmless.
        unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(self.0, millis) };
    }

    #[cfg(not(windows))]
    fn wait(&self, longest: Duration) {
        std::thread::sleep(longest.min(LONGEST_WAIT).min(Duration::from_millis(1)));
    }
}

/// One membership of a channel. Frames that it sends reach every other program on the channel.
pub struct Port {
    api: Arc<Api>,
    handle: PortHandle,
    mask: u64,
    arrived: Arrival,
    /// Whether lost frames are still to be reported. Also lets calls take turns.
    overrun: Mutex<bool>,
}

impl Port {
    pub fn send(&self, frame: &CanFrame) -> Result<(), VectorError> {
        let mut event = TxEvent::from(frame);
        let mut sent = 0;
        let _turn = self.overrun.lock().unwrap_or_else(PoisonError::into_inner);
        // SAFETY: The port is open, and one event is passed.
        let status =
            unsafe { (self.api.transmit)(self.handle, self.mask, 1, &mut sent, &mut event) };
        self.api.check("xlCanTransmitEx", status)
    }

    /// Waits up to `longest` for a frame from another program. May return `None` early.
    pub fn receive(&self, longest: Duration) -> Result<Option<Received>, VectorError> {
        if let Some(received) = self.next()? {
            return Ok(Some(received));
        }
        self.arrived.wait(longest);
        self.next()
    }

    /// Takes events from the queue until one matters.
    fn next(&self) -> Result<Option<Received>, VectorError> {
        let mut overrun = self.overrun.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if std::mem::take(&mut *overrun) {
                return Ok(Some(Received::Overrun));
            }
            let mut event = RxEvent::EMPTY;
            // SAFETY: The port is open, and the event has the size that its first field states.
            let status = unsafe { (self.api.receive)(self.handle, &mut event) };
            if status == QUEUE_IS_EMPTY {
                return Ok(None);
            }
            self.api.check("xlCanReceive", status)?;
            // The event that reports the loss can carry a frame itself.
            *overrun = event.overrun();
            if let Some(received) = event.frame() {
                return Ok(Some(received));
            }
        }
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        // SAFETY: The port is open and is not used afterwards. Failures leave nothing to undo.
        unsafe {
            (self.api.deactivate)(self.handle, self.mask);
            (self.api.close_port)(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_read_from_the_driver_configuration() {
        let mut bytes = vec![0; CONFIG_BYTES];
        bytes[CONFIG_COUNT] = 3;
        let mut record = |index: usize, name: &[u8], hardware, mask: u64, bus| {
            let at = CONFIG_HEADER + index * RECORD;
            bytes[at..at + name.len()].copy_from_slice(name);
            bytes[at + RECORD_HARDWARE] = hardware;
            bytes[at + RECORD_MASK..at + RECORD_MASK + 8].copy_from_slice(&mask.to_le_bytes());
            bytes[at + RECORD_CAPABILITIES + 3] = 0x80;
            bytes[at + RECORD_BUS] = bus;
        };
        record(0, b"VN1610 Channel 1", 55, 4, 1);
        record(1, b"LIN", 55, 8, 2);
        record(2, b"Virtual Channel 1", HARDWARE_VIRTUAL, 1, 1);
        let channels = parse_config(&bytes);
        let summary: Vec<_> = channels
            .iter()
            .map(|c| (c.number, c.name.as_str(), c.is_virtual, c.fd, c.mask))
            .collect();
        assert_eq!(
            summary,
            [
                (1, "VN1610 Channel 1", false, true, 4),
                (3, "Virtual Channel 1", true, true, 1)
            ]
        );
    }
}
