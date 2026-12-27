//! Список игр, который ведёт сама Windows (его использует Xbox Game Bar). Только чтение.

use crate::app::wide;
use std::ptr::{null, null_mut};
use windows_sys::Win32::System::Registry::*;

const KEY: &str = r"System\GameConfigStore\Children";

/// Полные пути к exe в нижнем регистре.
pub fn known_to_windows() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut root: HKEY = null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, wide(KEY).as_ptr(), 0, KEY_READ, &mut root) != 0 {
            return out;
        }
        let value = wide("MatchedExeFullPath");
        for index in 0.. {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            let status = RegEnumKeyExW(
                root, index, name.as_mut_ptr(), &mut len,
                null(), null_mut(), null_mut(), null_mut(),
            );
            if status != 0 {
                break;
            }
            let mut data = [0u16; 1024];
            let mut size = (data.len() * 2) as u32;
            let status = RegGetValueW(
                root, name.as_ptr(), value.as_ptr(), RRF_RT_REG_SZ,
                null_mut(), data.as_mut_ptr().cast(), &mut size,
            );
            if status == 0 {
                let end = data.iter().position(|&c| c == 0).unwrap_or(0);
                out.push(String::from_utf16_lossy(&data[..end]).to_lowercase());
            }
        }
        RegCloseKey(root);
    }
    out
}
