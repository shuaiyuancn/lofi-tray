#![windows_subsystem = "windows"]

mod audio;
mod settings;
mod tray;
mod wav;

use std::path::Path;
use std::process::ExitCode;
use std::ptr::null;
use std::time::{SystemTime, UNIX_EPOCH};

use lofi_tray::theory::Mood;
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, FALSE, GetLastError};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};

fn parse_mood(s: &str) -> Option<Mood> {
    match s.to_ascii_lowercase().as_str() {
        "focus" => Some(Mood::Focus),
        "chill" => Some(Mood::Chill),
        "sleepy" => Some(Mood::Sleepy),
        _ => None,
    }
}

fn try_cli_render() -> Option<ExitCode> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 || args[1] != "--render" {
        return None;
    }

    if args.len() < 4 || args.len() > 6 {
        return Some(ExitCode::from(2));
    }

    let out_path = Path::new(&args[2]);
    let seconds: f64 = match args[3].parse::<f64>() {
        Ok(v) if v.is_finite() && v > 0.0 => v,
        _ => return Some(ExitCode::from(2)),
    };
    let seed: u64 = if args.len() >= 5 {
        match args[4].parse() {
            Ok(v) => v,
            Err(_) => return Some(ExitCode::from(2)),
        }
    } else {
        1
    };
    let mood: Mood = if args.len() >= 6 {
        match parse_mood(&args[5]) {
            Some(m) => m,
            None => return Some(ExitCode::from(2)),
        }
    } else {
        Mood::Focus
    };

    match wav::render_wav(out_path, seconds, seed, mood, wav::DEFAULT_SAMPLE_RATE) {
        Ok(()) => Some(ExitCode::SUCCESS),
        Err(_) => Some(ExitCode::from(1)),
    }
}

fn time_seed() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0x1234_5678_9ABC_DEF0);
    let lo = nanos as u64;
    let hi = (nanos >> 64) as u64;
    lo ^ hi.rotate_left(17) ^ 0xA076_1D64_78BD_642F
}

fn main() -> ExitCode {
    // Hidden CLI render mode: never touches tray, mutex, or registry.
    if let Some(code) = try_cli_render() {
        return code;
    }

    // Per-monitor DPI awareness (v2) before creating any windows or querying icon metrics.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    // Single-instance guard in the Local\ namespace.
    let mutex_name: Vec<u16> = "Local\\LofiTray_SingleInstance_Mutex"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mutex = unsafe { CreateMutexW(null(), FALSE, mutex_name.as_ptr()) };
    if !mutex.is_null() && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(mutex);
        }
        return ExitCode::SUCCESS;
    }

    let initial_settings = settings::load_settings();
    if let Some(audio) = audio::AudioController::start(initial_settings, time_seed()) {
        tray::run_tray(audio, initial_settings);
    }

    if !mutex.is_null() {
        unsafe {
            CloseHandle(mutex);
        }
    }

    ExitCode::SUCCESS
}
