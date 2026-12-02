//! The few Win32 calls the window needs beyond winit. Coordinates here are physical pixels.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::{size_of, transmute, zeroed};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    BOOL, CloseHandle, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HWND, LPARAM,
    LRESULT, POINT, RECT, STILL_ACTIVE, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::{
    DWM_BB_BLURREGION, DWM_BB_ENABLE, DWM_BLURBEHIND, DWMWA_CLOAKED, DwmEnableBlurBehindWindow, DwmGetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    CombineRgn, CreateRectRgn, DeleteObject, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL, MONITORINFO, MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow, RGN_OR, SetWindowRgn,
};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegDeleteKeyValueW,
    RegGetValueW, RegSetKeyValueW,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, GetCurrentThreadId, GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook};
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, OFN_EXPLORER, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY, OFN_NOCHANGEDIR, OFN_NODEREFERENCELINKS,
    OFN_PATHMUSTEXIST, OPENFILENAMEW,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForSystem, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetActiveWindow, GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
};
use windows_sys::Win32::UI::Shell::{
    ABM_GETTASKBARPOS, APPBARDATA, DefSubclassProc, SHAppBarMessage, SetWindowSubclass, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MOVESIZEEND, EnumThreadWindows, EnumWindows, GA_ROOT,
    GetAncestor, GetClassNameW, GetClientRect, GetCursorPos, GWL_EXSTYLE, GWL_STYLE, GetForegroundWindow, GetMessageW,
    GetWindowLongW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST,
    IDOK, IDYES, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, MA_NOACTIVATE, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_SETFOREGROUND, MB_YESNO,
    MONITORINFOF_PRIMARY, MSG, MessageBoxW, STYLESTRUCT, SW_SHOWNOACTIVATE, SW_SHOWNORMAL, ShowWindow,
    SWP_ASYNCWINDOWPOS, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOREDRAW, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongW,
    SetWindowPos, WINDOWPOS, WINEVENT_OUTOFCONTEXT, WM_DISPLAYCHANGE, WM_DWMCOMPOSITIONCHANGED, WM_MOUSEACTIVATE,
    WM_NCACTIVATE, WM_NCCALCSIZE, WM_SIZE, WM_STYLECHANGING, WM_WINDOWPOSCHANGED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_CAPTION, WS_EX_TOPMOST, WindowFromPoint,
};

/// claude.ai's page of plan usage.
const CLAUDE_USAGE_PAGE: &str = "https://claude.ai/settings/usage";
/// The Claude app from the Microsoft Store (MSIX), as the Start menu launches it: packaged apps
/// can't be started from their exe.
const CLAUDE_STORE_APP: &str = r"shell:AppsFolder\Claude_pzs8sxrjxfjjc!Claude";

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

pub fn taskbar_rect() -> Option<RECT> {
    let mut data: APPBARDATA = unsafe { zeroed() };
    data.cbSize = size_of::<APPBARDATA>() as u32;
    let found = unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut data) } != 0;
    found.then_some(data.rc)
}

/// Windows draws a light taskbar (Settings > Colors > default Windows mode).
pub fn light_taskbar() -> bool {
    theme_setting("SystemUsesLightTheme") == Some(1)
}

/// This process's popup menus are dark: `dark_menus` follows Windows' default app mode, which
/// is dark (Settings > Colors > default app mode).
pub fn menus_are_dark() -> bool {
    dark_menus_supported() && theme_setting("AppsUseLightTheme") == Some(0)
}

/// Windows' apps are in light mode (Settings > Colors > default app mode), as they are until
/// it's set.
pub fn light_apps() -> bool {
    theme_setting("AppsUseLightTheme") != Some(0)
}

/// One of Windows' light and dark mode settings.
fn theme_setting(name: &str) -> Option<u32> {
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide(name);
    let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
    let data = (&mut value as *mut u32).cast();
    let status = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, null_mut(), data, &mut size)
    };
    (status == 0).then_some(value)
}

/// A string value from the registry.
fn registry_string(root: HKEY, key: &str, name: &str) -> Option<String> {
    let (key, name) = (wide(key), wide(name));
    let read = |data: *mut c_void, size: &mut u32| unsafe {
        RegGetValueW(root, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, null_mut(), data, size)
    };
    let mut size = 0;
    if read(null_mut(), &mut size) != 0 {
        return None;
    }
    let mut value = vec![0u16; size as usize / 2];
    if read(value.as_mut_ptr().cast(), &mut size) != 0 {
        return None;
    }
    value.truncate(size as usize / 2);
    Some(String::from_utf16_lossy(&value).trim_end_matches('\0').to_owned())
}

use crate::install::{RUN_KEY, RUN_VALUE};

/// How Windows' Run key starts this exe.
fn startup_command() -> Option<String> {
    std::env::current_exe().ok().map(|exe| format!("\"{}\"", exe.display()))
}

/// Whether Windows starts this exe when the user signs in. An entry for a copy of Cuota that
/// has since moved doesn't count, so turning the option on again fixes it.
pub fn starts_with_windows() -> bool {
    let entry = registry_string(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE);
    entry.zip(startup_command()).is_some_and(|(entry, command)| entry.eq_ignore_ascii_case(&command))
}

/// Adds this exe to the programs Windows starts at sign-in, or takes it off. Returns whether
/// that worked.
pub fn set_start_with_windows(on: bool) -> bool {
    let (key, name) = (wide(RUN_KEY), wide(RUN_VALUE));
    let status = if on {
        let Some(command) = startup_command() else { return false };
        let data = wide(&command);
        let bytes = (data.len() * size_of::<u16>()) as u32;
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, data.as_ptr().cast(), bytes) }
    } else {
        match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) } {
            ERROR_FILE_NOT_FOUND => 0,
            status => status,
        }
    };
    let on_off = if on { "on" } else { "off" };
    if status == 0 {
        crate::log::info!("Start with Windows turned {on_off}");
    } else {
        crate::log::warn!("Couldn't turn Start with Windows {on_off}: error {status}");
    }
    status == 0
}

/// Such as "Windows 11 24H2 (build 26100)", for the log.
pub fn windows_version() -> String {
    const KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let Some(build) = registry_string(HKEY_LOCAL_MACHINE, KEY, "CurrentBuild") else { return "Windows".into() };
    // Windows 11 still calls itself Windows 10 in ProductName; its builds start at 22000.
    let name = if build.parse::<u32>().is_ok_and(|build| build >= 22_000) { "Windows 11" } else { "Windows 10" };
    match registry_string(HKEY_LOCAL_MACHINE, KEY, "DisplayVersion") {
        Some(version) => format!("{name} {version} (build {build})"),
        None => format!("{name} (build {build})"),
    }
}

/// How to start the Claude desktop app, from the handler for claude:// links that it registers:
/// `"C:\...\claude.exe" "%1"`. `None` when it isn't installed.
fn claude_app() -> Option<String> {
    let command = registry_string(HKEY_CURRENT_USER, r"Software\Classes\claude\shell\open\command", "")?;
    let exe = command.trim_start().strip_prefix('"')?.split('"').next()?;
    Some(if exe.to_lowercase().contains(r"\windowsapps\") { CLAUDE_STORE_APP.to_owned() } else { exe.to_owned() })
}

pub fn claude_app_installed() -> bool {
    claude_app().is_some()
}

/// Opens the Claude app, or claude.ai's usage page in the browser when `app` is false or the
/// app isn't installed.
pub fn open_claude(app: bool) {
    let targets = app.then(claude_app).flatten().into_iter().chain([CLAUDE_USAGE_PAGE.to_owned()]).collect();
    shell_open(targets, None);
}

/// Opens a file, program, script or shortcut as double-clicking it in Explorer would, from its
/// own folder so a script finds what's beside it.
pub fn open_target(target: &str) {
    shell_open(vec![target.to_owned()], folder_of(target));
}

/// Opens a web page in the default browser.
pub fn open_page(url: &str) {
    shell_open(vec![url.to_owned()], None);
}

/// Shows `text` in a message box titled Cuota, with Yes and No buttons when `question`.
/// Returns whether Yes (or OK) was clicked.
pub fn message(text: &str, question: bool) -> bool {
    let style = if question { MB_YESNO | MB_ICONQUESTION } else { MB_OK | MB_ICONINFORMATION };
    let (text, title) = (wide(text), wide("Cuota"));
    let answer = unsafe { MessageBoxW(0, text.as_ptr(), title.as_ptr(), style | MB_SETFOREGROUND) };
    answer == IDYES || answer == IDOK
}

/// The folder `path` is in, if it names one.
fn folder_of(path: &str) -> Option<String> {
    let folder = Path::new(path).parent()?.to_string_lossy();
    (!folder.is_empty()).then(|| folder.into_owned())
}

/// Opens the first of `targets` the shell can, in `directory` if given. Starting things can
/// take a moment, so it happens on a thread of its own.
fn shell_open(targets: Vec<String>, directory: Option<String>) {
    std::thread::spawn(move || unsafe {
        // Some links are handled by shell extensions, which need COM.
        CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as _);
        let verb = wide("open");
        let directory = directory.map(|directory| wide(&directory));
        let directory = directory.as_ref().map_or(null(), |directory| directory.as_ptr());
        let mut failure = 0;
        for target in &targets {
            let wide_target = wide(target);
            // Values above 32 mean it opened; the others say why not.
            failure = ShellExecuteW(0, verb.as_ptr(), wide_target.as_ptr(), null(), directory, SW_SHOWNORMAL as _);
            if failure > 32 {
                return;
            }
        }
        crate::log::warn!("Couldn't open {} (error {failure})", targets.join(" or "));
    });
}

/// Opens File Explorer on the folder `file` is in, with `file` picked out.
pub fn show_in_folder(file: &Path) {
    let file = file.display().to_string();
    std::thread::spawn(move || unsafe {
        CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as _);
        let (verb, explorer, select) = (wide("open"), wide("explorer.exe"), wide(&format!("/select,\"{file}\"")));
        if ShellExecuteW(0, verb.as_ptr(), explorer.as_ptr(), select.as_ptr(), null(), SW_SHOWNORMAL as _) <= 32 {
            crate::log::warn!("Couldn't show {file} in File Explorer");
        }
    });
}

/// Asks for a file with Windows' Open dialog, owned by the active window and starting beside
/// `near` when that's a path. The dialog blocks the thread it runs on, so it gets one of its
/// own and the windows keep drawing. `done` gets the path picked, or `None` when cancelled.
pub fn browse_file(near: &str, done: impl FnOnce(Option<String>) + Send + 'static) {
    let owner = unsafe { GetActiveWindow() };
    let start_in = folder_of(near).map(|folder| wide(&folder));
    std::thread::spawn(move || {
        let picked = unsafe {
            CoInitializeEx(null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as _);
            let title = wide("Open on double-click");
            // Names and patterns in turn, each ended by a NUL, with one more from `wide`.
            let filter = wide("All files\0*.*\0Programs and scripts\0*.exe;*.bat;*.cmd;*.ps1;*.ahk;*.lnk\0");
            let mut path = vec![0u16; 32 * 1024];
            let mut dialog: OPENFILENAMEW = zeroed();
            dialog.lStructSize = size_of::<OPENFILENAMEW>() as u32;
            dialog.hwndOwner = owner;
            dialog.lpstrFilter = filter.as_ptr();
            dialog.lpstrFile = path.as_mut_ptr();
            dialog.nMaxFile = path.len() as u32;
            dialog.lpstrInitialDir = start_in.as_ref().map_or(null(), |folder| folder.as_ptr());
            dialog.lpstrTitle = title.as_ptr();
            // A shortcut is kept as one, so one to a Store app still opens it.
            dialog.Flags = OFN_EXPLORER
                | OFN_FILEMUSTEXIST
                | OFN_PATHMUSTEXIST
                | OFN_HIDEREADONLY
                | OFN_NOCHANGEDIR
                | OFN_NODEREFERENCELINKS;
            (GetOpenFileNameW(&mut dialog) != 0).then(|| {
                let len = path.iter().position(|&c| c == 0).unwrap_or(0);
                String::from_utf16_lossy(&path[..len])
            })
        };
        done(picked);
    });
}

/// Whether a process is still running. One running as administrator can't be looked into,
/// which still means it's there.
pub fn process_alive(pid: u32) -> bool {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process == 0 {
            return GetLastError() == ERROR_ACCESS_DENIED;
        }
        let mut code = 0;
        let read = GetExitCodeProcess(process, &mut code) != 0;
        CloseHandle(process);
        read && code == STILL_ACTIVE as u32
    }
}

/// Claims "one Cuota per sign-in" until the process exits. False when another Cuota still has it
/// after `wait`, as an updated copy waits for the one it replaces to quit.
pub fn first_instance(wait: Duration) -> bool {
    let name = wide(crate::install::MUTEX);
    let until = std::time::Instant::now() + wait;
    loop {
        unsafe {
            // The handle stays open, and so the name taken, for as long as this process runs.
            let mutex = CreateMutexW(null(), 0, name.as_ptr());
            if mutex == 0 || GetLastError() != ERROR_ALREADY_EXISTS {
                return true;
            }
            // Held open, it would keep the other copy's name taken after that one quits.
            CloseHandle(mutex);
        }
        if std::time::Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Lets this process's popup menus follow Windows' dark mode, as Windows' own apps do. That
/// takes uxtheme's unnamed SetPreferredAppMode (ordinal 135) and FlushMenuThemes (136), which
/// are stable from Windows 10 1903 on; older Windows keeps light menus.
pub fn dark_menus() {
    if !dark_menus_supported() {
        return;
    }
    const ALLOW_DARK: i32 = 1;
    type Proc = unsafe extern "system" fn() -> isize;
    unsafe {
        let uxtheme = LoadLibraryW(wide("uxtheme.dll").as_ptr());
        if uxtheme == 0 {
            return;
        }
        if let Some(set_preferred_app_mode) = GetProcAddress(uxtheme, 135 as *const u8) {
            transmute::<Proc, unsafe extern "system" fn(i32) -> i32>(set_preferred_app_mode)(ALLOW_DARK);
        }
        if let Some(flush_menu_themes) = GetProcAddress(uxtheme, 136 as *const u8) {
            transmute::<Proc, unsafe extern "system" fn()>(flush_menu_themes)();
        }
    }
}

/// Windows 10 1903 or later, where `dark_menus` works.
fn dark_menus_supported() -> bool {
    let build = registry_string(HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", "CurrentBuildNumber");
    build.and_then(|b| b.parse::<u32>().ok()).is_some_and(|build| build >= 18362)
}

pub fn cursor() -> POINT {
    let mut point = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut point) };
    point
}

/// Whether a point is on some monitor, so a saved position can't strand the window on a
/// monitor that has since been unplugged.
pub fn on_screen(x: i32, y: i32) -> bool {
    unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL) != 0 }
}

/// A monitor as Windows lays them out now.
#[derive(Clone)]
pub struct Monitor {
    /// Windows' name for it, like `\\.\DISPLAY2`.
    pub name: String,
    /// All of it, and the part the taskbar leaves free.
    pub area: RECT,
    pub work: RECT,
    /// The main display, where the taskbar's clock is.
    pub primary: bool,
    /// Physical pixels per point on it.
    pub scale: f32,
}

/// The monitors plugged in and on, in the order of the numbers Windows ends their names with.
pub fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, found: LPARAM) -> BOOL {
        let found = unsafe { &mut *(found as *mut Vec<Monitor>) };
        let mut info: MONITORINFOEXW = unsafe { zeroed() };
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(monitor, (&mut info as *mut MONITORINFOEXW).cast()) } != 0 {
            let length = info.szDevice.iter().position(|&c| c == 0).unwrap_or(info.szDevice.len());
            let (mut dpi, mut unused) = (0, 0);
            let read = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused) } >= 0;
            found.push(Monitor {
                name: String::from_utf16_lossy(&info.szDevice[..length]),
                area: info.monitorInfo.rcMonitor,
                work: info.monitorInfo.rcWork,
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                scale: if read && dpi > 0 { dpi as f32 / 96.0 } else { system_scale() },
            });
        }
        1
    }
    let mut found: Vec<Monitor> = Vec::new();
    unsafe { EnumDisplayMonitors(0, null(), Some(add), &mut found as *mut _ as LPARAM) };
    found.sort_by_cached_key(|monitor| display_number(&monitor.name));
    found
}

/// The number Windows ends a monitor's name with, 2 for `\\.\DISPLAY2`, to put them in order by.
/// Names without one go last.
fn display_number(name: &str) -> (u32, String) {
    let digits = name.len() - name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    (name[name.len() - digits..].parse().unwrap_or(u32::MAX), name.to_owned())
}

/// The part of the monitor nearest a point that the taskbar leaves free.
pub fn work_area(x: i32, y: i32) -> Option<RECT> {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        (GetMonitorInfoW(monitor, &mut info) != 0).then_some(info.rcWork)
    }
}

/// Physical pixels per point on the primary monitor, before any window exists.
pub fn system_scale() -> f32 {
    let dpi = unsafe { GetDpiForSystem() };
    dpi as f32 / 96.0
}

/// The panel's corner radius in physical pixels (as f32 bits), which its windows are cut to.
static CORNER_RADIUS: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// Each panel window, and the radius (as f32 bits) it was last cut to.
    static CUT: RefCell<Vec<(HWND, u32)>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "system" fn panel_window(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match message {
        // Returning 0 leaves the proposed rectangle as is: the client area is the whole window.
        WM_NCCALCSIZE if wparam != 0 => return 0,
        // With the window cut to a region, Windows draws a title bar itself, over the panel, for
        // a frame whenever the panel gains or loses the keyboard, title bar style or not. An
        // lParam of -1 tells it not to; winit still hears of the change.
        WM_NCACTIVATE => return unsafe { DefSubclassProc(window, message, wparam, -1) },
        // winit rewrites both styles whenever the window shows, hides or changes level.
        WM_STYLECHANGING if wparam as i32 == GWL_EXSTYLE => unsafe {
            (*(lparam as *mut STYLESTRUCT)).styleNew |= WS_EX_TOOLWINDOW;
        },
        WM_STYLECHANGING if wparam as i32 == GWL_STYLE => unsafe {
            (*(lparam as *mut STYLESTRUCT)).styleNew &= !WS_CAPTION;
        },
        // The new width and height are the low and high words.
        WM_SIZE => cut_corners(window, (lparam & 0xffff) as i32, (lparam >> 16 & 0xffff) as i32),
        WM_DWMCOMPOSITIONCHANGED | WM_DISPLAYCHANGE => see_through(window),
        _ => {}
    }
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

/// Sets up the panel's borderless window: its client area covers all of it, it's see-through,
/// it's cut to the panel's rounded corners as it resizes (see [`round_corners`]), and it's a
/// tool window without a title bar.
///
/// egui asks winit for a drop shadow on every borderless window, which winit gets by moving
/// the client area down a pixel: that leaves a line along the top and cuts the bottom row (the
/// panel's bottom border) off.
///
/// Tools that arrange app windows leave tool windows alone. One that moved new windows to the
/// cursor's monitor also put the panel back to its first size, cropping it. It also keeps the
/// panel out of Alt+Tab. See [`no_title_bar`] for the title bar.
pub fn set_up_panel(window: HWND) {
    unsafe {
        SetWindowSubclass(window, Some(panel_window), 1, 0);
        SetWindowLongW(window, GWL_EXSTYLE, GetWindowLongW(window, GWL_EXSTYLE) | WS_EX_TOOLWINDOW as i32);
        no_title_bar(window);
        let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        SetWindowPos(window, 0, 0, 0, 0, 0, flags);
    }
    see_through(window);
}

/// Lets the desktop show through wherever the window's pixels are transparent. winit asks
/// Windows for this once, when it makes the window; if Windows doesn't keep it, the panel's
/// transparent pixels turn black. Asked again here once the window is drawing, and after
/// display and compositor changes.
fn see_through(window: HWND) {
    unsafe {
        // An empty blur region: see-through without blurring what's behind.
        let region = CreateRectRgn(0, 0, -1, -1);
        let behind = DWM_BLURBEHIND {
            dwFlags: DWM_BB_ENABLE | DWM_BB_BLURREGION,
            fEnable: 1,
            hRgnBlur: region,
            fTransitionOnMaximized: 0,
        };
        let result = DwmEnableBlurBehindWindow(window, &behind);
        DeleteObject(region);
        if result < 0 {
            crate::log::warn!("Windows couldn't make the panel see-through (error {result:#x})");
        }
    }
}

/// Cuts a panel window to rounded corners of `radius` physical pixels, now and whenever it
/// resizes, so the corners stay clear even if Windows stops showing the desktop through it.
/// Only acts when that window's radius changes, so it can be called every frame.
pub fn round_corners(window: HWND, radius: f32) {
    CORNER_RADIUS.store(radius.to_bits(), Ordering::Relaxed);
    let changed = CUT.with_borrow_mut(|cut| {
        // Copies of the panel on other monitors come and go.
        cut.retain(|&(window, _)| unsafe { IsWindow(window) } != 0);
        match cut.iter_mut().find(|(cut, _)| *cut == window) {
            Some((_, bits)) => std::mem::replace(bits, radius.to_bits()) != radius.to_bits(),
            None => {
                cut.push((window, radius.to_bits()));
                true
            }
        }
    });
    if changed {
        let mut client: RECT = unsafe { zeroed() };
        unsafe { GetClientRect(window, &mut client) };
        cut_corners(window, client.right, client.bottom);
    }
}

fn cut_corners(window: HWND, width: i32, height: i32) {
    let insets = corner_insets(f32::from_bits(CORNER_RADIUS.load(Ordering::Relaxed)));
    let rows = (insets.len() as i32).min(height / 2);
    unsafe {
        if rows == 0 {
            SetWindowRgn(window, 0, 1);
            return;
        }
        let region = CreateRectRgn(0, rows, width, height - rows);
        for (y, &inset) in (0..rows).zip(&insets) {
            let inset = inset.min(width / 2);
            for top in [y, height - 1 - y] {
                let row = CreateRectRgn(inset, top, width - inset, top + 1);
                CombineRgn(region, region, row, RGN_OR);
                DeleteObject(row);
            }
        }
        // Windows owns the region from here on.
        SetWindowRgn(window, region, 1);
    }
}

/// How many pixels each row of a rounded corner leaves out, from the outermost row in: the ones
/// wholly outside an arc of `radius` pixels, widened by half a pixel for its anti-aliased edge.
fn corner_insets(radius: f32) -> Vec<i32> {
    let reach = radius + 0.5;
    (0..radius.ceil() as i32)
        .map(|y| {
            // From the arc's centre to the row's nearest edge, and how far the arc spreads there.
            let down = (radius - (y + 1) as f32).max(0.0);
            let spread = (reach * reach - down * down).max(0.0).sqrt();
            // Pixel x is out when even its inner edge, at x + 1, lies beyond the arc.
            ((radius - spread - 1.0).ceil() as i32).max(0)
        })
        .collect()
}

fn key_down(key: VIRTUAL_KEY) -> bool {
    let state = unsafe { GetAsyncKeyState(i32::from(key)) };
    state < 0
}

fn left_button_down() -> bool {
    key_down(VK_LBUTTON)
}

/// Either Ctrl key is held down, whichever window has the keyboard.
pub fn ctrl_down() -> bool {
    key_down(VK_CONTROL)
}

/// A mouse button is held down, wherever the pointer is.
pub fn mouse_down() -> bool {
    [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON].into_iter().any(key_down)
}

/// Where a window is on screen.
pub fn window_rect(window: HWND) -> RECT {
    let mut rect: RECT = unsafe { zeroed() };
    unsafe { GetWindowRect(window, &mut rect) };
    rect
}

/// Physical pixels per point on the window's monitor.
pub fn window_scale(window: HWND) -> f32 {
    match unsafe { GetDpiForWindow(window) } {
        0 => system_scale(),
        dpi => dpi as f32 / 96.0,
    }
}

/// Whether `window` is what shows at a point, rather than another window over it.
pub fn shows_at(window: HWND, x: i32, y: i32) -> bool {
    unsafe {
        let shown = WindowFromPoint(POINT { x, y });
        shown != 0 && GetAncestor(shown, GA_ROOT) == window
    }
}

/// Gives `window`'s class, which winit registers for all of Cuota's windows without an icon,
/// the exe's own (see build.rs). winit sets only each window's small icon, so the taskbar fell
/// back to Windows' blank one for the settings window.
pub fn use_exe_icon(window: HWND) {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GCLP_HICON, GCLP_HICONSM, GetSystemMetrics, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXICON, SM_CXSMICON,
        SM_CYICON, SM_CYSMICON, SetClassLongPtrW,
    };
    unsafe {
        let instance = GetModuleHandleW(null());
        for (index, width, height) in [(GCLP_HICON, SM_CXICON, SM_CYICON), (GCLP_HICONSM, SM_CXSMICON, SM_CYSMICON)] {
            // The icon group build.rs gives id 1.
            let icon = LoadImageW(instance, 1 as _, IMAGE_ICON, GetSystemMetrics(width), GetSystemMetrics(height), LR_DEFAULTCOLOR);
            if icon != 0 {
                SetClassLongPtrW(window, index, icon);
            }
        }
    }
}

/// The radius the panel's window is cut to, in physical pixels.
pub fn corner_radius() -> f32 {
    f32::from_bits(CORNER_RADIUS.load(Ordering::Relaxed))
}

/// One of this thread's windows, by title. eframe makes every window on the main thread, and
/// says nothing of the native windows behind viewports other than the first.
pub fn own_window(title: &str) -> Option<HWND> {
    unsafe extern "system" fn check(window: HWND, found: LPARAM) -> i32 {
        let (title, found) = unsafe { &mut *(found as *mut (Vec<u16>, HWND)) };
        let mut text = [0u16; 128];
        let length = unsafe { GetWindowTextW(window, text.as_mut_ptr(), text.len() as i32) };
        if usize::try_from(length).is_ok_and(|length| text[..length] == title[..title.len() - 1]) {
            *found = window;
            return 0;
        }
        1
    }
    let mut search = (wide(title), 0 as HWND);
    unsafe { EnumThreadWindows(GetCurrentThreadId(), Some(check), &mut search as *mut _ as LPARAM) };
    (search.1 != 0).then_some(search.1)
}

unsafe extern "system" fn pet_window(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match message {
        WM_NCCALCSIZE if wparam != 0 => return 0,
        WM_STYLECHANGING if wparam as i32 == GWL_EXSTYLE => unsafe {
            (*(lparam as *mut STYLESTRUCT)).styleNew |= WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        },
        WM_STYLECHANGING if wparam as i32 == GWL_STYLE => unsafe {
            (*(lparam as *mut STYLESTRUCT)).styleNew &= !WS_CAPTION;
        },
        // Clicking him leaves the keyboard with whatever had it.
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        // His own steps go ahead, but winit hears nothing moved (see place_window).
        WM_WINDOWPOSCHANGED if QUIET_MOVE.load(Ordering::Relaxed) => unsafe {
            let mut changed = *(lparam as *const WINDOWPOS);
            changed.flags |= SWP_NOMOVE;
            return DefSubclassProc(window, message, wparam, &mut changed as *mut WINDOWPOS as LPARAM);
        },
        WM_DWMCOMPOSITIONCHANGED | WM_DISPLAYCHANGE => see_through(window),
        _ => {}
    }
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
}

/// Sets up the desktop pet's borderless window as [`set_up_panel`] does the panel's, except
/// that it takes clicks without taking the keyboard from the window you're typing in, and its
/// shape comes from [`shape_window`] rather than rounded corners. Identify's numbers, which
/// show on each monitor for a moment, get the same.
pub fn set_up_pet(window: HWND) {
    unsafe {
        SetWindowSubclass(window, Some(pet_window), 2, 0);
        let style = GetWindowLongW(window, GWL_EXSTYLE) | (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as i32;
        SetWindowLongW(window, GWL_EXSTYLE, style);
        no_title_bar(window);
        let flags = SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        SetWindowPos(window, 0, 0, 0, 0, 0, flags);
    }
    see_through(window);
}

/// Takes away the title bar style that winit keeps on borderless windows, though nothing draws
/// one. Window tools go by that style: with it, the Windhawk mod Win+D per monitor took the
/// panel for an ordinary window, minimized it and turned always on top off. It leaves windows
/// alone that are always on top, tool windows and without a title bar. The windows' subclasses
/// keep it off as winit rewrites the style.
fn no_title_bar(window: HWND) {
    unsafe { SetWindowLongW(window, GWL_STYLE, GetWindowLongW(window, GWL_STYLE) & !(WS_CAPTION as i32)) };
}

/// Set while [`place_window`] moves the desktop pet.
static QUIET_MOVE: AtomicBool = AtomicBool::new(false);

/// Moves the desktop pet's window's top-left to `x`, `y`, and sizes it `width` by `height` when
/// given, in one step, so what it shows doesn't jump. A move alone needs no drawing, since the
/// compositor keeps what the window shows, and winit isn't told of it: either would draw him
/// again for every step he takes, on top of the frames he walks by, and each of those frames
/// would take another step.
pub fn place_window(window: HWND, x: i32, y: i32, size: Option<(i32, i32)>) {
    let (width, height) = size.unwrap_or_default();
    let keep = if size.is_none() { SWP_NOSIZE | SWP_NOREDRAW } else { 0 };
    QUIET_MOVE.store(true, Ordering::Relaxed);
    unsafe { SetWindowPos(window, 0, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE | keep) };
    QUIET_MOVE.store(false, Ordering::Relaxed);
}

/// Moves a panel window's top-left to `x`, `y` and sizes it `width` by `height`, in pixels, in
/// one step. Resized and then moved, as winit would, Windows can show it in between: resized
/// where it was, a jump each time it grows or shrinks about its middle.
pub fn set_bounds(window: HWND, x: i32, y: i32, width: i32, height: i32) {
    unsafe { SetWindowPos(window, 0, x, y, width, height, SWP_NOZORDER | SWP_NOACTIVATE) };
}

/// Cuts a window down to `rects`, in pixels from its top-left: elsewhere it neither draws nor
/// takes clicks, which go to whatever is behind it.
pub fn shape_window(window: HWND, rects: &[RECT]) {
    unsafe {
        let region = CreateRectRgn(0, 0, 0, 0);
        for rect in rects {
            let part = CreateRectRgn(rect.left, rect.top, rect.right, rect.bottom);
            CombineRgn(region, region, part, RGN_OR);
            DeleteObject(part);
        }
        // Windows owns the region from here on.
        SetWindowRgn(window, region, 1);
    }
}

/// `rect` with corners rounded to `radius` pixels, as rows: see [`corner_insets`].
pub fn rounded(rect: RECT, radius: f32) -> Vec<RECT> {
    let height = rect.bottom - rect.top;
    let insets = corner_insets(radius);
    let rows = (insets.len() as i32).min(height / 2);
    let mut rects = vec![RECT { top: rect.top + rows, bottom: rect.bottom - rows, ..rect }];
    for (y, &inset) in (0..rows).zip(&insets) {
        let inset = inset.min((rect.right - rect.left) / 2);
        for top in [rect.top + y, rect.bottom - 1 - y] {
            rects.push(RECT { left: rect.left + inset, top, right: rect.right - inset, bottom: top + 1 });
        }
    }
    rects
}

/// Keeps a window above all others, or puts it behind them.
pub fn set_on_top(window: HWND, on_top: bool) {
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
    unsafe {
        if on_top {
            SetWindowPos(window, HWND_TOPMOST, 0, 0, 0, 0, flags);
        } else {
            SetWindowPos(window, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
            SetWindowPos(window, HWND_BOTTOM, 0, 0, 0, 0, flags);
        }
    }
}

/// The window in front fills the whole monitor at `x`, `y`, taskbar and all: a full-screen
/// game, video, browser or presentation. A maximized window doesn't count, even with the
/// taskbar hidden. (Windows' own SHQueryUserNotificationState says "busy" for a full-screen
/// window on any monitor, and sometimes with none at all.)
pub fn full_screen_at(x: i32, y: i32) -> bool {
    unsafe {
        let front = GetForegroundWindow();
        if front == 0 || IsZoomed(front) != 0 {
            return false;
        }
        // The desktop and the taskbar fill their monitors too.
        let mut class = [0u16; 32];
        let length = GetClassNameW(front, class.as_mut_ptr(), class.len() as i32).max(0) as usize;
        let class = String::from_utf16_lossy(&class[..length]);
        if ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"].contains(&class.as_str()) {
            return false;
        }
        let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        if MonitorFromWindow(front, MONITOR_DEFAULTTONULL) != monitor {
            return false;
        }
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return false;
        }
        let (window, screen) = (window_rect(front), info.rcMonitor);
        window.left <= screen.left && window.top <= screen.top && window.right >= screen.right && window.bottom >= screen.bottom
    }
}

/// The panel's windows (one on each monitor it shows on), each with a flag that's set while it's
/// kept behind the other windows, on the desktop, rather than above them.
static KEPT: Mutex<Vec<(HWND, Arc<AtomicBool>)>> = Mutex::new(Vec::new());

unsafe extern "system" fn on_window_event(_: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32) {
    let front = unsafe { GetForegroundWindow() };
    let kept: Vec<_> = KEPT.lock().unwrap().iter().map(|(window, bottom)| (*window, bottom.load(Ordering::Relaxed))).collect();
    let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
    for (window, bottom) in kept {
        if bottom && window == front {
            // Clicked or being dragged: drop back behind other windows once the mouse is released.
            while left_button_down() {
                std::thread::sleep(Duration::from_millis(50));
            }
            unsafe { SetWindowPos(window, HWND_BOTTOM, 0, 0, 0, 0, flags) };
        } else if !bottom && let Some(why) = dropped(window) {
            crate::log::warn!("Something dropped the panel behind other windows ({why}), so Cuota put it back on top");
            unsafe { SetWindowPos(window, HWND_TOPMOST, 0, 0, 0, 0, flags) };
        }
    }
}

/// Why `window`, which should be above all other windows, has dropped behind some, if it has.
///
/// Windows can leave a topmost window among the ordinary ones while still marking it topmost,
/// so it never comes back up by itself. On 2026-12-02 the panel, and topmost windows of several
/// other programs, sat beneath ordinary windows after days of sleeps and wakes; what put them
/// there is unknown. A Windhawk mod that restores windows after Win+D also takes topmost away.
fn dropped(window: HWND) -> Option<String> {
    unsafe {
        if IsWindowVisible(window) == 0 || IsIconic(window) != 0 {
            return None;
        }
        if GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST == 0 {
            return Some("it was no longer kept on top".to_owned());
        }
    }
    covered_by(window).map(|cover| format!("{} was over it", describe(cover)))
}

/// The first window in front of `window` that isn't topmost: on screen, not minimized, and in
/// the same layer as it. None can be in front of a topmost window that's where it belongs.
fn covered_by(window: HWND) -> Option<HWND> {
    struct Search {
        window: HWND,
        band: Option<u32>,
        cover: HWND,
    }
    unsafe extern "system" fn check(other: HWND, search: LPARAM) -> BOOL {
        let search = unsafe { &mut *(search as *mut Search) };
        // Windows lists them front to back, so the ones after it are behind it.
        if other == search.window {
            return 0;
        }
        let shows = unsafe { IsWindowVisible(other) != 0 && IsIconic(other) == 0 } && !cloaked(other);
        let topmost = unsafe { GetWindowLongW(other, GWL_EXSTYLE) } as u32 & WS_EX_TOPMOST != 0;
        let other_layer = search.band.zip(band(other)).is_some_and(|(its, theirs)| its != theirs);
        if shows && !topmost && !other_layer {
            search.cover = other;
            return 0;
        }
        1
    }
    let mut search = Search { window, band: band(window), cover: 0 };
    unsafe { EnumWindows(Some(check), &mut search as *mut Search as LPARAM) };
    (search.cover != 0).then_some(search.cover)
}

/// Which of Windows' layers a window is in. Programs' windows share one, topmost or not; the
/// Start menu, notifications and the taskbar's tooltips are in layers above it, and needn't be
/// topmost to show over it. Windows doesn't document this, so `None` if it can't say.
fn band(window: HWND) -> Option<u32> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    type GetWindowBand = unsafe extern "system" fn(HWND, *mut u32) -> BOOL;
    static GET_WINDOW_BAND: OnceLock<Option<GetWindowBand>> = OnceLock::new();
    let get_window_band = *GET_WINDOW_BAND.get_or_init(|| unsafe {
        let user32 = GetModuleHandleW(wide("user32.dll").as_ptr());
        let found = GetProcAddress(user32, c"GetWindowBand".as_ptr().cast());
        found.map(|found| transmute::<unsafe extern "system" fn() -> isize, GetWindowBand>(found))
    });
    let mut band = 0;
    (unsafe { get_window_band?(window, &mut band) } != 0).then_some(band)
}

/// Windows keeps the window from showing without hiding it: a suspended Store app, or one on
/// another virtual desktop.
fn cloaked(window: HWND) -> bool {
    let mut cloaked = 0u32;
    let size = size_of::<u32>() as u32;
    let attribute = DWMWA_CLOAKED as u32;
    let result = unsafe { DwmGetWindowAttribute(window, attribute, &mut cloaked as *mut u32 as *mut c_void, size) };
    result >= 0 && cloaked != 0
}

/// Another program's window as the log names it: its program and its class, never its title,
/// which can say what someone's working on.
fn describe(window: HWND) -> String {
    let mut process = 0;
    unsafe { GetWindowThreadProcessId(window, &mut process) };
    let program = crate::install::process_exe(process)
        .and_then(|exe| exe.file_name().map(|name| name.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "another program".to_owned());
    let mut class = [0u16; 128];
    let length = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) }.max(0) as usize;
    format!("{program}'s {} window", String::from_utf16_lossy(&class[..length]))
}

/// Why a panel window that Cuota shows isn't on screen, if something else put it away: hidden,
/// minimized, or moved off every monitor.
pub fn put_away(window: HWND) -> Option<&'static str> {
    unsafe {
        if IsWindowVisible(window) == 0 {
            Some("hidden")
        } else if IsIconic(window) != 0 {
            Some("minimized")
        } else if MonitorFromWindow(window, MONITOR_DEFAULTTONULL) == 0 {
            Some("off every monitor")
        } else {
            None
        }
    }
}

/// Brings back a panel window that something put away: shown again without taking focus, onto
/// the nearest monitor's free area if it's off them all, and above other windows, or below
/// them on the desktop.
pub fn bring_back(window: HWND, on_top: bool) {
    unsafe {
        ShowWindow(window, SW_SHOWNOACTIVATE);
        let mut flags = SWP_NOSIZE | SWP_NOACTIVATE;
        let (mut x, mut y) = (0, 0);
        if MonitorFromWindow(window, MONITOR_DEFAULTTONULL) == 0 {
            let mut info: MONITORINFO = zeroed();
            info.cbSize = size_of::<MONITORINFO>() as u32;
            GetMonitorInfoW(MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST), &mut info);
            (x, y) = (info.rcWork.left + 40, info.rcWork.top + 40);
        } else {
            flags |= SWP_NOMOVE;
        }
        SetWindowPos(window, if on_top { HWND_TOPMOST } else { HWND_BOTTOM }, x, y, 0, 0, flags);
    }
}

/// Keeps a panel window where its mode puts it. On the desktop, while `bottom` is set: Windows
/// raises a window when it's clicked, so this sends it back behind the others afterwards.
/// Otherwise above all other windows, putting it back on top if it has dropped behind them (see
/// [`dropped`]). Event-driven (any program's window coming to the front, and finished drags in
/// this process, watched by one thread for all the windows), so it costs nothing while idle.
pub fn keep_in_place(window: HWND, bottom: Arc<AtomicBool>) {
    let mut kept = KEPT.lock().unwrap();
    kept.retain(|&(window, _)| unsafe { IsWindow(window) } != 0);
    kept.push((window, bottom));
    static WATCH: Once = Once::new();
    WATCH.call_once(|| {
        std::thread::spawn(|| unsafe {
            // Any program's window coming to the front, which is when a dropped panel ends up
            // beneath one (process 0 is all of them), and this process's finished drags.
            for (event, process) in [(EVENT_SYSTEM_FOREGROUND, 0), (EVENT_SYSTEM_MOVESIZEEND, std::process::id())] {
                SetWinEventHook(event, event, 0, Some(on_window_event), process, 0, WINEVENT_OUTOFCONTEXT);
            }
            let mut message: MSG = zeroed();
            while GetMessageW(&mut message, 0, 0, 0) > 0 {
                DispatchMessageW(&message);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_of_a_path() {
        assert_eq!(folder_of(r"C:\Tools\notes.bat").as_deref(), Some(r"C:\Tools"));
        assert_eq!(folder_of("notes.bat"), None);
        assert_eq!(folder_of(""), None);
    }

    #[test]
    fn monitors_go_in_the_order_of_their_numbers() {
        let mut names = [r"\\.\DISPLAY10", r"\\.\DISPLAY2", "Elsewhere", r"\\.\DISPLAY1"];
        names.sort_by_cached_key(|name| display_number(name));
        assert_eq!(names, [r"\\.\DISPLAY1", r"\\.\DISPLAY2", r"\\.\DISPLAY10", "Elsewhere"]);
        // This PC's own, whatever they are.
        let monitors = monitors();
        assert!(!monitors.is_empty() && monitors.iter().filter(|monitor| monitor.primary).count() == 1);
        assert!(monitors.iter().all(|monitor| monitor.scale >= 1.0 && monitor.work.right > monitor.work.left));
    }

    #[test]
    fn corners_keep_every_pixel_the_edge_touches() {
        assert!(corner_insets(0.0).is_empty());
        let insets = corner_insets(12.0);
        assert_eq!(insets.len(), 12);
        // Pixel 5 of the top row is 12.53 px from the arc's centre, past its 12.5 px reach; pixel 6 is within it.
        assert_eq!(insets[0], 6);
        assert_eq!(insets[11], 0);
        assert!(insets.windows(2).all(|pair| pair[0] >= pair[1]));
        // A fractional radius, as at a smaller panel size: its last row holds the arc's centre and keeps everything.
        assert_eq!(corner_insets(9.6).last(), Some(&0));
    }

    #[test]
    fn the_pets_card_is_cut_to_rounded_corners_wherever_it_is() {
        let card = RECT { left: 100, top: 50, right: 300, bottom: 130 };
        let rows = rounded(card, 12.0);
        let inside = |x: i32, y: i32| rows.iter().any(|r| (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y));
        // The same corners as the panel's, moved to where the card is.
        assert!(!inside(100, 50) && !inside(105, 50) && inside(106, 50));
        assert!(!inside(299, 129) && inside(293, 129));
        assert!(inside(100, 90) && inside(299, 90) && !inside(99, 90) && !inside(300, 90));
        assert!(rows.iter().all(|r| r.left >= card.left && r.right <= card.right && r.top >= card.top && r.bottom <= card.bottom));
    }

    #[test]
    fn finds_its_own_window_by_title() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        unsafe {
            let (class, title) = (wide("STATIC"), wide("Cuota test window"));
            let window = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), WS_POPUP, 0, 0, 10, 10, 0, 0, 0, null());
            assert_ne!(window, 0);
            assert_eq!(own_window("Cuota test window"), Some(window));
            assert_eq!(own_window("Cuota test"), None, "the whole title");
            DestroyWindow(window);
        }
    }

    #[test]
    fn the_panel_window_is_cut_to_its_rounded_corners() {
        use windows_sys::Win32::Graphics::Gdi::{GetWindowRgn, PtInRegion};
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP};
        unsafe {
            let class = wide("STATIC");
            let window = CreateWindowExW(0, class.as_ptr(), null(), WS_POPUP, 0, 0, 200, 80, 0, 0, 0, null());
            assert_ne!(window, 0);
            round_corners(window, 12.0);
            let region = CreateRectRgn(0, 0, 0, 0);
            GetWindowRgn(window, region);
            let inside = |x, y| PtInRegion(region, x, y) != 0;
            // Each corner loses the pixels its top row leaves out, mirrored.
            assert!(!inside(0, 0) && !inside(5, 0) && inside(6, 0));
            assert!(!inside(194, 79) && inside(193, 79));
            assert!(inside(0, 40) && inside(199, 40) && inside(100, 0) && inside(100, 79));
            DeleteObject(region);
            DestroyWindow(window);
        }
    }

    #[test]
    fn the_panel_and_the_pet_have_no_title_bar_whatever_rewrites_their_style() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_OVERLAPPEDWINDOW};
        unsafe {
            let class = wide("STATIC");
            for set_up in [set_up_panel, set_up_pet] {
                // winit's borderless windows keep a title bar style, as this one starts with.
                let style = WS_OVERLAPPEDWINDOW;
                let window = CreateWindowExW(0, class.as_ptr(), null(), style, -30000, -30000, 60, 40, 0, 0, 0, null());
                assert_ne!(window, 0);
                assert_ne!(GetWindowLongW(window, GWL_STYLE) as u32 & WS_CAPTION, 0);
                set_up(window);
                assert_eq!(GetWindowLongW(window, GWL_STYLE) as u32 & WS_CAPTION, 0);
                // As winit writes its styles back whenever the window shows, hides or changes level.
                SetWindowLongW(window, GWL_STYLE, (GetWindowLongW(window, GWL_STYLE) as u32 | WS_CAPTION) as i32);
                assert_eq!(GetWindowLongW(window, GWL_STYLE) as u32 & WS_CAPTION, 0);
                assert_ne!(GetWindowLongW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW, 0);
                DestroyWindow(window);
            }
        }
    }

    #[test]
    fn a_panel_beneath_an_ordinary_window_has_dropped() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, WS_POPUP, WS_VISIBLE};
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        unsafe {
            let class = wide("STATIC");
            // Off every monitor, so nothing shows, though Windows counts them as on screen.
            let make = |topmost| {
                let style = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | topmost;
                CreateWindowExW(style, class.as_ptr(), null(), WS_POPUP | WS_VISIBLE, -30000, -30000, 60, 40, 0, 0, 0, null())
            };
            let (panel, other) = (make(WS_EX_TOPMOST), make(0));
            assert!(panel != 0 && other != 0);
            assert_eq!(dropped(panel), None, "covered by {:?}", covered_by(panel));
            // Taken off the top, as the Win+D mod does to the windows it brings back.
            SetWindowPos(panel, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
            assert!(dropped(panel).is_some());
            // Then passed by an ordinary window, brought forward the way that mod does it.
            SetWindowPos(other, HWND_TOPMOST, 0, 0, 0, 0, flags);
            SetWindowPos(other, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
            assert_eq!(covered_by(panel), Some(other));
            // What the watcher does about it.
            SetWindowPos(panel, HWND_TOPMOST, 0, 0, 0, 0, flags);
            assert_eq!(dropped(panel), None);
            DestroyWindow(panel);
            DestroyWindow(other);
        }
    }
}
