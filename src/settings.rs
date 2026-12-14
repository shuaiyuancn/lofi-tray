use std::ptr::{null, null_mut};

use lofi_tray::theory::Mood;
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

#[derive(Copy, Clone, Debug)]
pub struct Settings {
    pub mood: Mood,
    /// Volume percentage: 25, 50, 75, or 100.
    pub volume_pct: u32,
    pub crackle: bool,
    pub rain: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mood: Mood::Focus,
            volume_pct: 75,
            crackle: true,
            rain: false,
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn clamp_volume(v: u32) -> u32 {
    match v {
        0..=37 => 25,
        38..=62 => 50,
        63..=87 => 75,
        _ => 100,
    }
}

unsafe fn query_dword(hkey: HKEY, name: &str) -> Option<u32> {
    let wname = wide(name);
    let mut reg_type = 0u32;
    let mut val = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegQueryValueExW(
            hkey,
            wname.as_ptr(),
            null(),
            &mut reg_type,
            (&mut val as *mut u32).cast::<u8>(),
            &mut size,
        )
    };
    if status == ERROR_SUCCESS && reg_type == REG_DWORD && size == 4 {
        Some(val)
    } else {
        None
    }
}

unsafe fn set_dword(hkey: HKEY, name: &str, val: u32) {
    let wname = wide(name);
    let bytes = val.to_le_bytes();
    unsafe {
        RegSetValueExW(
            hkey,
            wname.as_ptr(),
            0,
            REG_DWORD,
            bytes.as_ptr(),
            bytes.len() as u32,
        );
    }
}

pub fn load_settings() -> Settings {
    let mut s = Settings::default();
    let subkey = wide("Software\\LofiTray");
    let mut hkey: HKEY = null_mut();
    let status =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
    if status != ERROR_SUCCESS {
        return s;
    }

    unsafe {
        if let Some(m) = query_dword(hkey, "Mood") {
            s.mood = Mood::from_u32(m);
        }
        if let Some(v) = query_dword(hkey, "Volume") {
            s.volume_pct = clamp_volume(v);
        }
        if let Some(c) = query_dword(hkey, "Crackle") {
            s.crackle = c != 0;
        }
        if let Some(r) = query_dword(hkey, "Rain") {
            s.rain = r != 0;
        }
        RegCloseKey(hkey);
    }
    s
}

pub fn save_settings(s: &Settings) {
    let subkey = wide("Software\\LofiTray");
    let mut hkey: HKEY = null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            null(),
            &mut hkey,
            null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        return;
    }

    unsafe {
        set_dword(hkey, "Mood", s.mood.to_u32());
        set_dword(hkey, "Volume", clamp_volume(s.volume_pct));
        set_dword(hkey, "Crackle", u32::from(s.crackle));
        set_dword(hkey, "Rain", u32::from(s.rain));
        RegCloseKey(hkey);
    }
}

fn current_exe_quoted_wide() -> Option<Vec<u16>> {
    let mut buf = vec![0u16; 32_768];
    let len = unsafe { GetModuleFileNameW(null_mut(), buf.as_mut_ptr(), buf.len() as u32) };
    if len == 0 || (len as usize) >= buf.len() {
        return None;
    }
    let path = &buf[..len as usize];
    let mut quoted = Vec::with_capacity(path.len() + 3);
    quoted.push(b'"' as u16);
    quoted.extend_from_slice(path);
    quoted.push(b'"' as u16);
    quoted.push(0);
    Some(quoted)
}

/// Checks whether `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\LofiTray` is present.
pub fn is_autostart_enabled() -> bool {
    let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let val_name = wide("LofiTray");
    let mut hkey: HKEY = null_mut();
    let status =
        unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
    if status != ERROR_SUCCESS {
        return false;
    }
    let mut reg_type = 0u32;
    let mut size = 0u32;
    let q = unsafe {
        RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            null(),
            &mut reg_type,
            null_mut(),
            &mut size,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    q == ERROR_SUCCESS && reg_type == REG_SZ && size > 2
}

/// Writes or deletes the `LofiTray` autostart value in `HKCU\...\Run`.
pub fn set_autostart_enabled(enable: bool) {
    let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let val_name = wide("LofiTray");
    let mut hkey: HKEY = null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            null(),
            &mut hkey,
            null_mut(),
        )
    };
    if status != ERROR_SUCCESS {
        return;
    }

    unsafe {
        if enable {
            if let Some(quoted) = current_exe_quoted_wide() {
                RegSetValueExW(
                    hkey,
                    val_name.as_ptr(),
                    0,
                    REG_SZ,
                    quoted.as_ptr().cast::<u8>(),
                    (quoted.len() * 2) as u32,
                );
            }
        } else {
            RegDeleteValueW(hkey, val_name.as_ptr());
        }
        RegCloseKey(hkey);
    }
}
