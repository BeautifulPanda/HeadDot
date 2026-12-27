//! Определяет, игра ли сейчас на переднем плане. Только штатные запросы к Windows,
//! в процесс игры ничего не внедряется и память не читается.

use windows_sys::Win32::Foundation::{CloseHandle, HWND, POINT, RECT};
use crate::model::Config;
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetClientRect, GetWindowThreadProcessId, IsIconic,
};

/// Полноэкранные и библиотечные программы, которые играми не являются.
const NOT_GAMES: &[&str] = &[
    "explorer.exe", "searchhost.exe", "searchapp.exe", "shellexperiencehost.exe",
    "startmenuexperiencehost.exe", "lockapp.exe", "textinputhost.exe", "snippingtool.exe",
    "screenclippinghost.exe", "applicationframehost.exe", "systemsettings.exe",
    "chrome.exe", "msedge.exe", "firefox.exe", "opera.exe", "brave.exe", "browser.exe",
    "vivaldi.exe", "vlc.exe", "mpc-hc64.exe", "mpc-be64.exe", "potplayermini64.exe",
    "steam.exe", "steamwebhelper.exe", "epicgameslauncher.exe", "riotclientux.exe",
    "riot client.exe", "battle.net.exe", "eadesktop.exe", "upc.exe", "discord.exe",
    "telegram.exe", "whatsapp.exe", "obs64.exe", "powerpnt.exe", "code.exe", "devenv.exe",
    "claude.exe", "windowsterminal.exe", "headdot.exe", "msedgewebview2.exe", "wallpaper32.exe", "wallpaper64.exe",
];

const GAME_DIRS: &[&str] = &[
    r"\steamapps\common\",
    r"\epic games\",
    r"\riot games\",
    r"\gog galaxy\games\",
    r"\ea games\",
    r"\ubisoft game launcher\games\",
    r"\xboxgames\",
];

/// `path` полный путь к exe или пустая строка, если Windows его не отдала.
/// `windows_list` пути игр из реестра в нижнем регистре.
pub fn is_game(path: &str, windows_list: &[String], cfg: &Config) -> bool {
    let path = path.to_lowercase();
    let exe = file_name(&path);
    if exe.is_empty() || listed(&cfg.ignored, exe) {
        return false;
    }
    // Явный выбор пользователя важнее любых эвристик.
    if listed(&cfg.extra, exe) || cfg.presets.iter().any(|p| p.has_game(exe)) {
        return true;
    }
    !never_game(&path)
        && (GAME_DIRS.iter().any(|d| path.contains(d)) || windows_list.contains(&path))
}

pub fn never_game(path: &str) -> bool {
    let path = path.to_lowercase();
    NOT_GAMES.contains(&file_name(&path)) || path.contains(r"\wallpaper_engine\")
}

fn listed(list: &[String], exe: &str) -> bool {
    list.iter().any(|g| g.eq_ignore_ascii_case(exe))
}

pub fn file_name(path: &str) -> &str {
    path.rsplit(['\\', '/']).next().unwrap_or("")
}

pub struct Window {
    pub path: String,
    /// Центр клиентской области в экранных координатах.
    pub center: (i32, i32),
}

/// None для свёрнутых окон и самого рабочего стола.
pub unsafe fn inspect(hwnd: HWND) -> Option<Window> {
    if hwnd.is_null() || IsIconic(hwnd) != 0 {
        return None;
    }
    let mut class = [0u16; 64];
    let n = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
    let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
    if ["Progman", "WorkerW", "Shell_TrayWnd"].contains(&class.as_str()) {
        return None;
    }

    let mut client: RECT = std::mem::zeroed();
    let mut origin = POINT { x: 0, y: 0 };
    if GetClientRect(hwnd, &mut client) == 0 || ClientToScreen(hwnd, &mut origin) == 0 {
        return None;
    }
    Some(Window {
        path: process_path(hwnd),
        center: (origin.x + client.right / 2, origin.y + client.bottom / 2),
    })
}

unsafe fn process_path(hwnd: HWND) -> String {
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
    if process.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len);
    CloseHandle(process);
    if ok == 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_games_from_lists() {
        let cfg = Config::default();
        let win = vec![r"c:\peak\peak.exe".to_string()];
        assert!(is_game(r"D:\SteamLibrary\steamapps\common\Foo\foo.exe", &win, &cfg));
        assert!(is_game(r"C:\PEAK\PEAK.exe", &win, &cfg));
        // Полный экран сам по себе игрой не делает.
        assert!(!is_game(r"D:\Apps\foo.exe", &win, &cfg));
        assert!(!is_game("", &win, &cfg));
    }

    #[test]
    fn user_choice_wins() {
        let mut cfg = Config::default();
        let discord = r"C:\x\Discord.exe";
        let win = vec![discord.to_lowercase()];
        assert!(!is_game(discord, &win, &cfg));
        cfg.set_game_enabled("discord.exe", true);
        assert!(is_game(discord, &win, &cfg));
        cfg.set_game_enabled("discord.exe", false);
        assert!(!is_game(discord, &win, &cfg));
        let steam = r"D:\steamapps\common\Foo\foo.exe";
        cfg.set_game_enabled("Foo.exe", false);
        assert!(!is_game(steam, &win, &cfg));
    }
}
