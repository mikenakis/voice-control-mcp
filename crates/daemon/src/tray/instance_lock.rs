use std::io;
use std::path::Path;

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows_sys::Win32::System::Threading::{CreateMutexW, ReleaseMutex};

/// [Claude] Holds the named mutex that tells that a tray application runs for a state folder; dropping it releases the
/// [Claude] mutex, so that a new instance can start while this one exits.
pub struct InstanceLock(HANDLE);

impl InstanceLock {
    /// [Claude] Returns the lock, or `None` when another instance holds it.
    pub fn acquire(state_folder: &Path) -> io::Result<Option<Self>> {
        // [Claude] Mutex names may not contain backslashes, and the same folder may be spelled in different cases.
        let name = format!(
            "VoiceControlMcpTray-{}",
            state_folder
                .to_string_lossy()
                .to_lowercase()
                .replace('\\', "/")
        );
        let name = super::wide(name);
        // SAFETY: [Claude] The name is null-terminated and outlives the call.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 1, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // PEARL: [Claude] CreateMutexW succeeds when the mutex exists already, without giving ownership, and says so
        // [Claude] only through the last error.
        // SAFETY: [Claude] GetLastError has no preconditions.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: [Claude] The handle came from CreateMutexW and is closed only here.
            unsafe { CloseHandle(handle) };
            return Ok(None);
        }
        Ok(Some(Self(handle)))
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        // SAFETY: [Claude] The handle is owned by this lock, and the main thread both acquires and drops it, as
        // [Claude] ReleaseMutex requires.
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}
