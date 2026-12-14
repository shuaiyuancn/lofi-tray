use std::cell::Cell;
use std::ptr::{null, null_mut};
use std::thread;
use std::time::Duration;

use lofi_tray::theory::Mood;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, TRUE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CheckMenuRadioItem, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
    GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HICON, HMENU, ICONINFO,
    MF_BYCOMMAND, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PostMessageW,
    PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON,
    SetForegroundWindow, SetWindowLongPtrW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON,
    TrackPopupMenu, TranslateMessage, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_ENDSESSION,
    WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_USER, WNDCLASSEXW, WS_OVERLAPPED,
};

use crate::audio::AudioController;
use crate::settings::{self, Settings};

const WM_TRAYICON: u32 = WM_USER + 1;
const TRAY_ICON_ID: u32 = 1;

const IDM_PLAY_PAUSE: usize = 1001;
const IDM_NEXT_TUNE: usize = 1002;
const IDM_MOOD_FOCUS: usize = 1100;
const IDM_MOOD_CHILL: usize = 1101;
const IDM_MOOD_SLEEPY: usize = 1102;
const IDM_VOL_25: usize = 1200;
const IDM_VOL_50: usize = 1201;
const IDM_VOL_75: usize = 1202;
const IDM_VOL_100: usize = 1203;
const IDM_CRACKLE: usize = 1300;
const IDM_RAIN: usize = 1301;
const IDM_AUTOSTART: usize = 1302;
const IDM_QUIT: usize = 1400;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct TrayState {
    hwnd: HWND,
    audio: AudioController,
    settings: Cell<Settings>,
    icon_playing: HICON,
    icon_paused: HICON,
    taskbar_created_msg: u32,
    icon_added: Cell<bool>,
    menu_open: Cell<bool>,
}

impl TrayState {
    fn current_icon(&self) -> HICON {
        if self.audio.is_playing() {
            self.icon_playing
        } else {
            self.icon_paused
        }
    }

    fn current_tip(&self) -> &'static str {
        if self.audio.is_playing() {
            "Lofi Tray - playing"
        } else {
            "Lofi Tray - paused"
        }
    }

    fn make_nid(&self) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = TRAY_ICON_ID;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAYICON;
        nid.hIcon = self.current_icon();
        let tip_w = wide(self.current_tip());
        let len = tip_w.len().min(nid.szTip.len());
        nid.szTip[..len].copy_from_slice(&tip_w[..len]);
        nid
    }

    /// Startup-only icon add with retries in case Explorer's tray is still starting at logon.
    fn add_icon_with_retry(&self) {
        let nid = self.make_nid();
        for attempt in 0..20 {
            let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
            if ok != 0 {
                self.icon_added.set(true);
                return;
            }
            if attempt < 19 {
                thread::sleep(Duration::from_millis(500));
            }
        }
    }

    /// Single non-blocking attempt to add the tray icon (e.g., on TaskbarCreated).
    fn add_icon_once(&self) {
        let nid = self.make_nid();
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
        self.icon_added.set(ok != 0);
    }

    /// Single non-blocking attempt to update the tray icon and tooltip.
    fn update_icon(&self) {
        let nid = self.make_nid();
        if self.icon_added.get() {
            let ok = unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
            if ok == 0 {
                self.icon_added.set(false);
            }
        } else {
            self.add_icon_once();
        }
    }

    fn remove_icon(&self) {
        if self.icon_added.get() {
            let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.hwnd;
            nid.uID = TRAY_ICON_ID;
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            self.icon_added.set(false);
        }
    }

    fn show_context_menu(&self) {
        if self.menu_open.get() {
            return;
        }
        self.menu_open.set(true);

        let cur = self.settings.get();
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                self.menu_open.set(false);
                return;
            }

            let play_label = if self.audio.is_playing() {
                wide("Pause")
            } else {
                wide("Play")
            };
            AppendMenuW(menu, MF_STRING, IDM_PLAY_PAUSE, play_label.as_ptr());

            let next_label = wide("Next tune");
            AppendMenuW(menu, MF_STRING, IDM_NEXT_TUNE, next_label.as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, null());

            // Mood submenu (radio items)
            let mood_menu = CreatePopupMenu();
            if !mood_menu.is_null() {
                let f_lbl = wide("Focus");
                let c_lbl = wide("Chill");
                let s_lbl = wide("Sleepy");
                AppendMenuW(mood_menu, MF_STRING, IDM_MOOD_FOCUS, f_lbl.as_ptr());
                AppendMenuW(mood_menu, MF_STRING, IDM_MOOD_CHILL, c_lbl.as_ptr());
                AppendMenuW(mood_menu, MF_STRING, IDM_MOOD_SLEEPY, s_lbl.as_ptr());
                let checked_mood = match cur.mood {
                    Mood::Focus => IDM_MOOD_FOCUS as u32,
                    Mood::Chill => IDM_MOOD_CHILL as u32,
                    Mood::Sleepy => IDM_MOOD_SLEEPY as u32,
                };
                CheckMenuRadioItem(
                    mood_menu,
                    IDM_MOOD_FOCUS as u32,
                    IDM_MOOD_SLEEPY as u32,
                    checked_mood,
                    MF_BYCOMMAND,
                );
                let mood_title = wide("Mood");
                AppendMenuW(menu, MF_POPUP, mood_menu as usize, mood_title.as_ptr());
            }

            // Volume submenu (radio items)
            let vol_menu = CreatePopupMenu();
            if !vol_menu.is_null() {
                let v25 = wide("25%");
                let v50 = wide("50%");
                let v75 = wide("75%");
                let v100 = wide("100%");
                AppendMenuW(vol_menu, MF_STRING, IDM_VOL_25, v25.as_ptr());
                AppendMenuW(vol_menu, MF_STRING, IDM_VOL_50, v50.as_ptr());
                AppendMenuW(vol_menu, MF_STRING, IDM_VOL_75, v75.as_ptr());
                AppendMenuW(vol_menu, MF_STRING, IDM_VOL_100, v100.as_ptr());
                let checked_vol = match cur.volume_pct {
                    0..=37 => IDM_VOL_25 as u32,
                    38..=62 => IDM_VOL_50 as u32,
                    63..=87 => IDM_VOL_75 as u32,
                    _ => IDM_VOL_100 as u32,
                };
                CheckMenuRadioItem(
                    vol_menu,
                    IDM_VOL_25 as u32,
                    IDM_VOL_100 as u32,
                    checked_vol,
                    MF_BYCOMMAND,
                );
                let vol_title = wide("Volume");
                AppendMenuW(menu, MF_POPUP, vol_menu as usize, vol_title.as_ptr());
            }

            AppendMenuW(menu, MF_SEPARATOR, 0, null());

            let crackle_flag = if cur.crackle {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            let crackle_lbl = wide("Vinyl crackle");
            AppendMenuW(
                menu,
                MF_STRING | crackle_flag,
                IDM_CRACKLE,
                crackle_lbl.as_ptr(),
            );

            let rain_flag = if cur.rain { MF_CHECKED } else { MF_UNCHECKED };
            let rain_lbl = wide("Rain");
            AppendMenuW(menu, MF_STRING | rain_flag, IDM_RAIN, rain_lbl.as_ptr());

            let autostart_flag = if settings::is_autostart_enabled() {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            let autostart_lbl = wide("Start with Windows");
            AppendMenuW(
                menu,
                MF_STRING | autostart_flag,
                IDM_AUTOSTART,
                autostart_lbl.as_ptr(),
            );

            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            let quit_lbl = wide("Quit");
            AppendMenuW(menu, MF_STRING, IDM_QUIT, quit_lbl.as_ptr());

            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);

            // Standard Win32 tray menu dismissal pattern.
            SetForegroundWindow(self.hwnd);
            TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                null(),
            );
            PostMessageW(self.hwnd, WM_NULL, 0, 0);

            DestroyMenu(menu);
            let _ = mood_menu as HMENU;
            let _ = vol_menu as HMENU;
        }

        self.menu_open.set(false);
    }

    fn handle_command(&self, cmd_id: usize) {
        match cmd_id {
            IDM_PLAY_PAUSE => {
                self.audio.toggle_playing();
                self.update_icon();
            }
            IDM_NEXT_TUNE => {
                self.audio.next_tune();
                if !self.audio.is_playing() {
                    self.audio.set_playing(true);
                    self.update_icon();
                }
            }
            IDM_MOOD_FOCUS | IDM_MOOD_CHILL | IDM_MOOD_SLEEPY => {
                let mood = match cmd_id {
                    IDM_MOOD_CHILL => Mood::Chill,
                    IDM_MOOD_SLEEPY => Mood::Sleepy,
                    _ => Mood::Focus,
                };
                let mut cur = self.settings.get();
                cur.mood = mood;
                self.settings.set(cur);
                self.audio.set_mood(mood);
                settings::save_settings(&cur);
            }
            IDM_VOL_25 | IDM_VOL_50 | IDM_VOL_75 | IDM_VOL_100 => {
                let vol = match cmd_id {
                    IDM_VOL_25 => 25,
                    IDM_VOL_50 => 50,
                    IDM_VOL_75 => 75,
                    _ => 100,
                };
                let mut cur = self.settings.get();
                cur.volume_pct = vol;
                self.settings.set(cur);
                self.audio.set_volume_pct(vol);
                settings::save_settings(&cur);
            }
            IDM_CRACKLE => {
                let mut cur = self.settings.get();
                cur.crackle = !cur.crackle;
                self.settings.set(cur);
                self.audio.set_crackle(cur.crackle);
                settings::save_settings(&cur);
            }
            IDM_RAIN => {
                let mut cur = self.settings.get();
                cur.rain = !cur.rain;
                self.settings.set(cur);
                self.audio.set_rain(cur.rain);
                settings::save_settings(&cur);
            }
            IDM_AUTOSTART => {
                let enabled = settings::is_autostart_enabled();
                settings::set_autostart_enabled(!enabled);
            }
            IDM_QUIT => {
                self.remove_icon();
                self.audio.stop();
                unsafe {
                    DestroyWindow(self.hwnd);
                }
            }
            _ => {}
        }
    }
}

impl Drop for TrayState {
    fn drop(&mut self) {
        self.remove_icon();
        self.audio.stop();
        unsafe {
            if !self.icon_playing.is_null() {
                DestroyIcon(self.icon_playing);
            }
            if !self.icon_paused.is_null() {
                DestroyIcon(self.icon_paused);
            }
        }
    }
}

/// Runs the hidden top-level tray window and its Win32 message loop until quit.
pub fn run_tray(audio: AudioController, initial_settings: Settings) {
    unsafe {
        let hinstance = GetModuleHandleW(null());
        let class_name = wide("LofiTrayHiddenWindow");

        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(wnd_proc);
        wc.hInstance = hinstance;
        wc.lpszClassName = class_name.as_ptr();
        RegisterClassExW(&wc);

        let title = wide("Lofi Tray");
        // Hidden top-level window (NOT HWND_MESSAGE) so we receive TaskbarCreated broadcasts.
        let hwnd = CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }

        let icon_w = GetSystemMetrics(SM_CXSMICON).clamp(16, 64);
        let icon_h = GetSystemMetrics(SM_CYSMICON).clamp(16, 64);
        let icon_playing = create_tray_icon(icon_w, icon_h, true);
        let icon_paused = create_tray_icon(icon_w, icon_h, false);

        let taskbar_created_w = wide("TaskbarCreated");
        let taskbar_created_msg = RegisterWindowMessageW(taskbar_created_w.as_ptr());

        let state = Box::new(TrayState {
            hwnd,
            audio,
            settings: Cell::new(initial_settings),
            icon_playing,
            icon_paused,
            taskbar_created_msg,
            icon_added: Cell::new(false),
            menu_open: Cell::new(false),
        });
        state.add_icon_with_retry();

        let state_ptr = Box::into_raw(state);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Always free from the original pointer (GetWindowLongPtrW returns 0 on a destroyed HWND).
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Box::from_raw(state_ptr));
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState };
    if !state_ptr.is_null() {
        // Shared reference only (&TrayState with interior Cell) so re-entrant calls
        // during TrackPopupMenu / DestroyWindow never alias &mut.
        let state = unsafe { &*state_ptr };

        if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
            state.icon_added.set(false);
            state.add_icon_once();
            return 0;
        }

        match msg {
            WM_TRAYICON => {
                if state.menu_open.get() {
                    return 0;
                }
                let mouse_msg = (lparam as u32) & 0xFFFF;
                match mouse_msg {
                    WM_LBUTTONUP => {
                        state.audio.toggle_playing();
                        state.update_icon();
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        state.show_context_menu();
                    }
                    _ => {}
                }
                return 0;
            }
            WM_COMMAND => {
                let cmd_id = wparam & 0xFFFF;
                state.handle_command(cmd_id);
                return 0;
            }
            WM_ENDSESSION => {
                if wparam != 0 {
                    state.remove_icon();
                    state.audio.stop();
                }
                return 0;
            }
            WM_DESTROY => {
                state.remove_icon();
                state.audio.stop();
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    PostQuitMessage(0);
                }
                return 0;
            }
            _ => {}
        }
    }

    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Draws a 32-bit BGRA alpha-blended tray icon at `(width, height)` with 4x4 supersampling.
/// Uses a dark slate disc with a bright outer ring so it is legible on both light and dark taskbars.
fn create_tray_icon(width: i32, height: i32, playing: bool) -> HICON {
    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = width;
    bmi.bmiHeader.biHeight = -height; // Top-down DIB
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut bits: *mut core::ffi::c_void = null_mut();
    let hbm_color =
        unsafe { CreateDIBSection(null_mut(), &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
    if hbm_color.is_null() || bits.is_null() {
        return null_mut();
    }

    let pixel_count = (width * height) as usize;
    let pixels = unsafe { std::slice::from_raw_parts_mut(bits.cast::<u8>(), pixel_count * 4) };

    let w_f = width as f32;
    let h_f = height as f32;

    for y in 0..height {
        for x in 0..width {
            let mut acc_r = 0.0f32;
            let mut acc_g = 0.0f32;
            let mut acc_b = 0.0f32;
            let mut acc_a = 0.0f32;

            // 4x4 supersampling for crisp edges at any DPI.
            for sy in 0..4 {
                for sx in 0..4 {
                    let nx = ((x as f32 + (sx as f32 + 0.5) * 0.25) / w_f) * 2.0 - 1.0;
                    let ny = ((y as f32 + (sy as f32 + 0.5) * 0.25) / h_f) * 2.0 - 1.0;
                    let (r, g, b, a) = sample_icon_pixel(nx, ny, playing);
                    acc_r += r * a;
                    acc_g += g * a;
                    acc_b += b * a;
                    acc_a += a;
                }
            }

            let inv = 1.0 / 16.0;
            let a = (acc_a * inv).clamp(0.0, 1.0);
            let (r, g, b) = if acc_a > 1e-5 {
                (
                    (acc_r / acc_a).clamp(0.0, 1.0),
                    (acc_g / acc_a).clamp(0.0, 1.0),
                    (acc_b / acc_a).clamp(0.0, 1.0),
                )
            } else {
                (0.0, 0.0, 0.0)
            };

            // Premultiplied BGRA for Windows 32-bit alpha icons.
            let idx = ((y * width + x) as usize) * 4;
            pixels[idx] = (b * a * 255.0).round() as u8;
            pixels[idx + 1] = (g * a * 255.0).round() as u8;
            pixels[idx + 2] = (r * a * 255.0).round() as u8;
            pixels[idx + 3] = (a * 255.0).round() as u8;
        }
    }

    let hbm_mask = unsafe { CreateBitmap(width, height, 1, 1, null()) };
    let icon_info = ICONINFO {
        fIcon: TRUE,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hicon = unsafe { CreateIconIndirect(&icon_info) };
    unsafe {
        DeleteObject(hbm_color.cast());
        if !hbm_mask.is_null() {
            DeleteObject(hbm_mask.cast());
        }
    }
    hicon
}

/// Evaluates the icon color `(r, g, b, a)` in normalized coordinates `[-1, 1] x [-1, 1]`.
fn sample_icon_pixel(x: f32, y: f32, playing: bool) -> (f32, f32, f32, f32) {
    let dist = (x * x + y * y).sqrt();
    if dist > 0.96 {
        return (0.0, 0.0, 0.0, 0.0);
    }

    // Outer dark charcoal rim (high contrast on light taskbars)
    if dist > 0.87 {
        return (0.11, 0.13, 0.19, 1.0);
    }
    // Crisp bright ring (high contrast on dark taskbars)
    if dist > 0.77 {
        return (0.94, 0.95, 0.97, 1.0);
    }

    // Inner glyph
    if playing {
        // Right-pointing play triangle centered slightly right for optical balance
        let in_tri = (-0.24..=0.40).contains(&x) && {
            let t = (x + 0.24) / 0.64; // 0 at left edge, 1 at tip
            let half_h = 0.38 * (1.0 - t);
            y.abs() <= half_h
        };
        if in_tri {
            return (1.0, 0.99, 0.96, 1.0);
        }
        // Warm amber vinyl label
        (0.89, 0.56, 0.22, 1.0)
    } else {
        // Two crisp vertical pause bars
        let in_bars =
            y.abs() <= 0.34 && ((-0.30..=-0.10).contains(&x) || (0.10..=0.30).contains(&x));
        if in_bars {
            return (0.96, 0.97, 0.99, 1.0);
        }
        // Muted slate-indigo paused background
        (0.32, 0.37, 0.48, 1.0)
    }
}
