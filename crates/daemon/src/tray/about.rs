//! [Claude] The About window of the tray: the version of the program, the time of its build and a link to its repository.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{HWND, LPARAM, S_OK, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    TASKDIALOGCONFIG, TDCBF_OK_BUTTON, TDF_ALLOW_DIALOG_CANCELLATION, TDF_ENABLE_HYPERLINKS, TDN_HYPERLINK_CLICKED,
    TaskDialogIndirect,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows_sys::core::{HRESULT, PCWSTR};

use super::wide;

const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
// [Claude] build.rs sets VOICE_CONTROL_COMMIT to the short hash of the commit that the program is built from.
const COMMIT: &str = env!("VOICE_CONTROL_COMMIT");
// [Claude] The icon resource that build.rs links into the program.
const PROGRAM_ICON_RESOURCE: usize = 1;

// [Claude] The tray offers "About" again while the About window is open, because the menu of the icon keeps working.
static OPEN: AtomicBool = AtomicBool::new(false);

/// [Claude] Shows the About window and returns when it is closed, or at once when it is open already.
/// [Claude] The window runs a message loop of its own, so the caller must not hold a borrow of the tray.
pub fn show() {
    if OPEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let title = wide("About Voice Control MCP");
    let heading = wide("Voice Control MCP");
    let repository_text = REPOSITORY.trim_start_matches("https://");
    let content = wide(format!(
        "Version {} (commit {COMMIT})\nBuilt {}\n<a href=\"{REPOSITORY}\">{repository_text}</a>",
        env!("CARGO_PKG_VERSION"),
        build_time_text(),
    ));
    let mut config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        ..Default::default()
    };
    // [Claude] Assign the fields one by one, because TASKDIALOGCONFIG is packed, which rules out references to them.
    // SAFETY: [Claude] A null module name asks for the module of the executable.
    config.hInstance = unsafe { GetModuleHandleW(std::ptr::null()) };
    config.dwFlags = TDF_ENABLE_HYPERLINKS | TDF_ALLOW_DIALOG_CANCELLATION;
    config.dwCommonButtons = TDCBF_OK_BUTTON;
    config.pszWindowTitle = title.as_ptr();
    // [Claude] A resource number in place of the name of the icon is the MAKEINTRESOURCE convention of Win32.
    config.Anonymous1.pszMainIcon = PROGRAM_ICON_RESOURCE as PCWSTR;
    config.pszMainInstruction = heading.as_ptr();
    config.pszContent = content.as_ptr();
    config.pfCallback = Some(callback);
    // SAFETY: [Claude] The strings are null-terminated and outlive the call, which returns when the window closes.
    unsafe {
        TaskDialogIndirect(
            &config,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    OPEN.store(false, Ordering::SeqCst);
}

/// [Claude] Opens a link of the About window in the default browser.
unsafe extern "system" fn callback(
    _window: HWND,
    message: u32,
    _wparam: WPARAM,
    lparam: LPARAM,
    _data: isize,
) -> HRESULT {
    if message == TDN_HYPERLINK_CLICKED as u32 {
        let operation = wide("open");
        // SAFETY: [Claude] For TDN_HYPERLINK_CLICKED, `lparam` is the null-terminated target of the link; the strings
        // [Claude] outlive the call.
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                lparam as PCWSTR,
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
    }
    S_OK
}

/// [Claude] Returns the time at which the program was linked, in GMT, such as "2026-12-12 17:23 GMT".
fn build_time_text() -> String {
    let time = UNIX_EPOCH + Duration::from_secs(u64::from(link_timestamp()));
    let text = humantime::format_rfc3339_seconds(time).to_string();
    format!("{} GMT", text[..16].replace('T', " "))
}

/// [Claude] Returns the TimeDateStamp of the COFF header of the program, which the linker sets to the time of linking,
/// [Claude] in seconds since 1970 GMT.
/// [Claude] The program reads it from its own image in memory, rather than have build.rs record a time, because build.rs
/// [Claude] runs only when its inputs change, not at every build.
fn link_timestamp() -> u32 {
    // SAFETY: [Claude] A null module name asks for the module of the executable, whose image begins with a DOS header;
    // [Claude] at offset 0x3C that holds the offset of the PE signature, which the COFF header follows, with
    // [Claude] TimeDateStamp at offset 4 of it.
    unsafe {
        let image = GetModuleHandleW(std::ptr::null()).cast::<u8>();
        let pe_offset = image.add(0x3C).cast::<u32>().read_unaligned() as usize;
        image.add(pe_offset + 8).cast::<u32>().read_unaligned()
    }
}
