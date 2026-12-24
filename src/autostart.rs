//! "Start with Windows" via the per-user Run registry key (no admin needed),
//! plus single-instance guard and Windows locale unit detection.

use std::ffi::c_void;
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "HoverSky";
const INTL_KEY: &str = r"Control Panel\International";
const INSTANCE_MUTEX: &str = r"Local\HoverSky_SingleInstance";
const ERROR_ALREADY_EXISTS: u32 = 183;

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attrs: *const c_void, initial_owner: i32, name: *const u16) -> *mut c_void;
    fn GetLastError() -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

/// Keeps the named Win32 mutex alive for the lifetime of the process.
pub struct InstanceGuard(*mut c_void);

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Test isolation switch (debug / isolated builds only): blocks registry writes and
/// separates the single-instance mutex so tests never disturb the installed app.
#[allow(unexpected_cfgs)]
pub fn isolated() -> bool {
    cfg!(any(debug_assertions, hoversky_isolated)) && std::env::var_os("HOVERSKY_ISOLATED").is_some()
}

/// Acquires the process-wide single-instance mutex; returns `None` if another instance holds it.
pub fn acquire_single_instance() -> Option<InstanceGuard> {
    if isolated() {
        let name = std::env::var("HOVERSKY_MUTEX")
            .unwrap_or_else(|_| r"Local\HoverSky_Isolated".to_string());
        return acquire_mutex(&name);
    }
    acquire_mutex(INSTANCE_MUTEX)
}

pub fn acquire_mutex(name: &str) -> Option<InstanceGuard> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
        if handle.is_null() {
            // Fail open if the OS refuses to create a mutex.
            return Some(InstanceGuard(std::ptr::null_mut()));
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(handle);
            return None;
        }
        Some(InstanceGuard(handle))
    }
}

/// The tray follows the "system" theme (taskbar), not the apps theme.
pub fn taskbar_is_light() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.get_value::<u32, _>("SystemUsesLightTheme"))
        .map(|v| v != 0)
        .unwrap_or(false)
}

/// Windows "Measurement system" preference: "0" = metric (Celsius), "1" = US (Fahrenheit).
pub fn parse_imeasure(val: &str) -> bool {
    val.trim() == "0"
}

pub fn system_prefers_celsius() -> bool {
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(INTL_KEY)
        .and_then(|k| k.get_value::<String, _>("iMeasure"))
        .map(|v| parse_imeasure(&v))
        .unwrap_or(true)
}

pub fn is_enabled() -> bool {
    if isolated() {
        return false;
    }
    RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey(RUN_KEY)
        .and_then(|k| k.get_value::<String, _>(VALUE))
        .is_ok()
}

pub fn set(enabled: bool) -> std::io::Result<()> {
    if isolated() {
        return Ok(());
    }
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(RUN_KEY)?;
    if enabled {
        let exe = std::env::current_exe()?;
        key.set_value(VALUE, &format!("\"{}\"", exe.display()))
    } else {
        match key.delete_value(VALUE) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Moves a "Start with Windows" entry left by the old name (Zephyr) to the new
/// one, so the app never starts twice.
pub fn migrate_legacy() {
    if isolated() {
        return;
    }
    let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN_KEY, winreg::enums::KEY_ALL_ACCESS) else { return };
    if key.delete_value("Zephyr").is_ok() {
        let _ = set(true);
    }
}

/// Names the toast sender: without this entry Windows shows "Windows PowerShell".
pub fn register_app_id(app_id: &str) -> bool {
    if isolated() {
        return false;
    }
    RegKey::predef(HKEY_CURRENT_USER)
        .create_subkey(format!(r"Software\Classes\AppUserModelId\{app_id}"))
        .and_then(|(key, _)| key.set_value("DisplayName", &"HoverSky"))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_instance_mutex_blocks_duplicate_until_dropped() {
        let name = format!(r"Local\HoverSky_Test_{}", std::process::id());
        let first = acquire_mutex(&name);
        assert!(first.is_some(), "first instance should acquire mutex");
        assert!(acquire_mutex(&name).is_none(), "second instance should be blocked");
        drop(first);
        assert!(acquire_mutex(&name).is_some(), "mutex should be released on drop");
    }

    #[test]
    fn imeasure_maps_metric_to_celsius_and_us_to_fahrenheit() {
        assert!(parse_imeasure("0"));
        assert!(parse_imeasure(" 0 "));
        assert!(!parse_imeasure("1"));
        assert!(!parse_imeasure(""));
    }
}
