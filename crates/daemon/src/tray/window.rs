use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_ERROR, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, MF_GRAYED, MF_SEPARATOR,
    MF_STRING, MSG, PostMessageW, RegisterClassW, RegisterWindowMessageW,
    SM_MENUDROPALIGNMENT, SW_SHOWNORMAL, SetForegroundWindow, SetMenuDefaultItem, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage,
    WM_APP, WM_LBUTTONDBLCLK, WM_NULL, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};

use crate::log_file::Log;

use super::folders::Folders;
use super::host::{DaemonState, DaemonStatus, Host, StartDaemon};
use super::icons::StatusIconSet;
use super::{about, wide};

// [Claude] Windows cuts the tooltip of a notification icon at 127 characters, the size of `szTip` without its null.
const MAXIMUM_TOOLTIP_LENGTH: usize = 127;
// [Claude] The host posts STATUS_CHANGED to the window after it sends a status to the channel of the window.
const STATUS_CHANGED: u32 = WM_APP;
const NOTIFY_ICON_EVENT: u32 = WM_APP + 1;
pub const ICON_ID: u32 = 1;
const OPEN_LOG_COMMAND: usize = 1;
const RESTART_COMMAND: usize = 2;
const QUIT_COMMAND: usize = 3;
const ABOUT_COMMAND: usize = 4;
pub const WINDOW_CLASS: &str = "VoiceControlMcp";

// [Claude] Explorer broadcasts this message when it starts again after a crash, with a notification area that has
// [Claude] forgotten every icon.
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

thread_local! {
    // [Claude] The window procedure reaches the tray through this cell, because Win32 calls it with nothing but the
    // [Claude] window.
    // [Claude] No borrow may be held across a call that runs a message loop, such as TrackPopupMenu, because the window
    // [Claude] procedure borrows the cell again from inside it.
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// [Claude] Shows the icon of Voice Control MCP in the notification area, with the state of the daemon in its picture
/// [Claude] and its tooltip, and the menu items "Open log", "Restart", "About" and "Quit", and runs the daemon.
/// [Claude] Never returns, because the host ends the program.
pub fn run(folders: &Folders, machine: Option<String>, file_log: Log, start_daemon: StartDaemon) -> ! {
    let window = create_window();
    let title = match &machine {
        Some(machine) => format!("Voice Control MCP ({machine})"),
        None => "Voice Control MCP".to_owned(),
    };
    let (sender, statuses) = mpsc::channel();
    // [Claude] Carry the window across threads as an address, because raw pointers are not `Send`; window handles are
    // [Claude] valid in every thread.
    let window_address = window as usize;
    let host = Host::new(
        folders.clone(),
        file_log,
        Box::new(move |status| {
            if sender.send(status).is_ok() {
                // SAFETY: [Claude] PostMessageW takes any window handle and fails harmlessly once the window is gone.
                unsafe { PostMessageW(window_address as HWND, STATUS_CHANGED, 0, 0) };
            }
        }),
        Box::new(move || delete_icon(window_address as HWND)),
        Box::new(move |title, text| show_notification(window_address as HWND, title, text)),
    );
    let log = host.log();
    let tray = Tray {
        window,
        title,
        icons: StatusIconSet::new().expect("the icons of the notification area can't be made"),
        log_path: folders.log_file(),
        log: host.log(),
        host,
        statuses,
        status: DaemonStatus { state: DaemonState::Updating, text: "starting".to_owned() },
    };
    tray.add_icon();
    TRAY.with_borrow_mut(|cell| *cell = Some(tray));

    log(&format!("started, running Voice Control MCP from {}", folders.repository.display()));
    with_tray(|tray| tray.host.start(start_daemon));
    run_message_loop();
    // [Claude] Wait for the host to end the program, because the message loop ends only when Windows ends the session.
    loop {
        std::thread::park();
    }
}

/// [Claude] Removes the icon of `window` from the notification area; Shell_NotifyIconW may be called from any thread.
pub fn delete_icon(window: HWND) {
    let data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ICON_ID,
        ..Default::default()
    };
    // SAFETY: [Claude] `data` is fully initialized and outlives the call.
    unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
}

/// [Claude] Shows a notification with `title` and `text` from the icon of `window`, which Windows shows as a toast;
/// [Claude] Shell_NotifyIconW may be called from any thread.
fn show_notification(window: HWND, title: &str, text: &str) {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ICON_ID,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_ERROR,
        ..Default::default()
    };
    // [Claude] Cut both texts to their fields, keeping the null at the end of each.
    let fill = |field: &mut [u16], value: &str| {
        let room = field.len() - 1;
        for (slot, unit) in field.iter_mut().zip(value.encode_utf16().take(room)) {
            *slot = unit;
        }
    };
    fill(&mut data.szInfoTitle, title);
    fill(&mut data.szInfo, text);
    // SAFETY: [Claude] `data` is fully initialized and outlives the call.
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
}

struct Tray {
    window: HWND,
    title: String,
    icons: StatusIconSet,
    log_path: PathBuf,
    log: Log,
    host: Host,
    statuses: Receiver<DaemonStatus>,
    status: DaemonStatus,
}

impl Tray {
    fn add_icon(&self) {
        let data = self.notify_icon_data();
        // SAFETY: [Claude] `data` is fully initialized and outlives the call.
        unsafe { Shell_NotifyIconW(NIM_ADD, &data) };
    }

    fn show_statuses(&mut self) {
        while let Ok(status) = self.statuses.try_recv() {
            self.status = status;
        }
        let data = self.notify_icon_data();
        // SAFETY: [Claude] `data` is fully initialized and outlives the call.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    fn notify_icon_data(&self) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: NOTIFY_ICON_EVENT,
            hIcon: self.icons.icon_for(self.status.state),
            ..Default::default()
        };
        let tooltip = format!("{}: {}", self.title, self.status.text);
        for (slot, unit) in data
            .szTip
            .iter_mut()
            .zip(tooltip.encode_utf16().take(MAXIMUM_TOOLTIP_LENGTH))
        {
            *slot = unit;
        }
        data
    }

    fn restart_enabled(&self) -> bool {
        matches!(
            self.status.state,
            DaemonState::Running | DaemonState::Connected | DaemonState::Failed
        )
    }

    fn execute(&self, command: usize) {
        match command {
            OPEN_LOG_COMMAND => self.open_log(),
            RESTART_COMMAND => self.host.restart(),
            QUIT_COMMAND => self.host.quit(),
            _ => {}
        }
    }

    fn open_log(&self) {
        let path = &self.log_path;
        if !path.exists() {
            (self.log)("Open log");
        }
        let operation = wide("open");
        let file = wide(path);
        // SAFETY: [Claude] Both strings are null-terminated and outlive the call.
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                operation.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // PEARL: [Claude] ShellExecuteW returns an HINSTANCE that is no instance but a number, which is greater than 32
        // [Claude] on success.
        if result as usize <= 32 {
            (self.log)(&format!(
                "Open log: {} can't be opened (error {})",
                path.display(),
                result as usize
            ));
        }
    }
}

fn with_tray<R>(action: impl FnOnce(&mut Tray) -> R) -> Option<R> {
    TRAY.with_borrow_mut(|cell| cell.as_mut().map(action))
}

fn create_window() -> HWND {
    let class_name = wide(WINDOW_CLASS);
    // SAFETY: [Claude] A null module name asks for the module of the executable.
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class = WNDCLASSW {
        lpfnWndProc: Some(window_procedure),
        hInstance: instance,
        lpszClassName: class_name.as_ptr(),
        ..Default::default()
    };
    let taskbar_created = wide("TaskbarCreated");
    // [Claude] Create a top-level window that is never shown, rather than a message-only window, because only top-level
    // [Claude] windows receive the TaskbarCreated broadcast.
    // SAFETY: [Claude] The strings are null-terminated and outlive the calls; RegisterClassW copies the class.
    let window = unsafe {
        TASKBAR_CREATED.store(
            RegisterWindowMessageW(taskbar_created.as_ptr()),
            Ordering::Relaxed,
        );
        RegisterClassW(&class);
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    assert!(
        !window.is_null(),
        "the window of the tray can't be created: {}",
        std::io::Error::last_os_error()
    );
    window
}

fn run_message_loop() {
    let mut message = MSG::default();
    // SAFETY: [Claude] `message` outlives each call, and GetMessageW fills it before the other two read it.
    unsafe {
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn window_procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        STATUS_CHANGED => {
            with_tray(Tray::show_statuses);
            0
        }
        NOTIFY_ICON_EVENT => {
            // [Claude] Take the mouse message from the low word only, since that is where the notification area puts
            // [Claude] it.
            match lparam as u32 & 0xFFFF {
                WM_RBUTTONUP => {
                    let restart_enabled = with_tray(|tray| tray.restart_enabled()).unwrap_or(false);
                    match show_menu(window, restart_enabled) {
                        // [Claude] Show the About window outside of `with_tray`, because the window runs a message
                        // [Claude] loop, which calls this window procedure again.
                        Some(ABOUT_COMMAND) => about::show(),
                        Some(command) => {
                            with_tray(|tray| tray.execute(command));
                        }
                        None => {}
                    }
                }
                WM_LBUTTONDBLCLK => {
                    with_tray(|tray| tray.open_log());
                }
                _ => {}
            }
            0
        }
        _ if message == TASKBAR_CREATED.load(Ordering::Relaxed) => {
            with_tray(|tray| tray.add_icon());
            0
        }
        // SAFETY: [Claude] The arguments are those that Windows passed to this window procedure.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

/// [Claude] Shows the menu of the icon at the mouse and returns the command chosen, if any.
fn show_menu(window: HWND, restart_enabled: bool) -> Option<usize> {
    let open_log = wide("Open log");
    let restart = wide("Restart");
    let about = wide("About");
    let quit = wide("Quit");
    let restart_flags = if restart_enabled {
        MF_STRING
    } else {
        MF_STRING | MF_GRAYED
    };
    // SAFETY: [Claude] GetSystemMetrics has no preconditions.
    let alignment = if unsafe { GetSystemMetrics(SM_MENUDROPALIGNMENT) } != 0 {
        TPM_RIGHTALIGN
    } else {
        TPM_LEFTALIGN
    };
    let mut cursor = POINT::default();
    // SAFETY: [Claude] The strings are null-terminated and outlive the calls, which copy them into the menu; the menu
    // [Claude] is destroyed before returning.
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        AppendMenuW(menu, MF_STRING, OPEN_LOG_COMMAND, open_log.as_ptr());
        AppendMenuW(menu, restart_flags, RESTART_COMMAND, restart.as_ptr());
        AppendMenuW(menu, MF_STRING, ABOUT_COMMAND, about.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        AppendMenuW(menu, MF_STRING, QUIT_COMMAND, quit.as_ptr());
        // [Claude] Make "Open log" the default item, which shows in bold, because a double click on the icon does it.
        SetMenuDefaultItem(menu, OPEN_LOG_COMMAND as u32, 0);
        GetCursorPos(&mut cursor);
        // PEARL: [Claude] A menu of a notification icon closes on a click elsewhere only if its window is in the
        // [Claude] foreground, and it reopens wrongly the next time unless a message is posted to the window after it.
        SetForegroundWindow(window);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | alignment;
        let command = TrackPopupMenu(menu, flags, cursor.x, cursor.y, 0, window, std::ptr::null());
        PostMessageW(window, WM_NULL, 0, 0);
        DestroyMenu(menu);
        usize::try_from(command)
            .ok()
            .filter(|&command| command != 0)
    }
}
