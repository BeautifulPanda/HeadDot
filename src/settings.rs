//! Окно настроек на WebView2. Работает отдельным процессом: пишет файл настроек и
//! просит оверлей его перечитать.

use crate::app::{self, wide};
use crate::model::*;
use crate::{detect, games, media, render};
use serde_json::{json, Value};
use std::ptr::null;
use std::sync::mpsc;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::WindowExtWindows;
use tao::window::WindowBuilder;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use wry::{WebContext, WebViewBuilder};

const HTML: &str = include_str!("ui.html");

enum Signal {
    /// Команда из интерфейса.
    Ui(String),
    /// Готовые кадры превью.
    Preview(Value),
}

/// Долгая подготовка кадров не должна останавливать окно. Из накопившихся запросов берётся последний.
fn start_preview_worker(proxy: EventLoopProxy<Signal>) -> mpsc::Sender<Preset> {
    let (sender, requests) = mpsc::channel::<Preset>();
    std::thread::spawn(move || {
        // Прочитанный файл остаётся в памяти, чтобы ползунки не читали его заново.
        let mut cache: Cache = None;
        while let Ok(mut look) = requests.recv() {
            while let Ok(newer) = requests.try_recv() {
                look = newer;
            }
            let frames = unsafe { preview(&look, &mut cache) };
            if proxy.send_event(Signal::Preview(frames)).is_err() {
                break;
            }
        }
    });
    sender
}

pub fn run() {
    let event_loop = EventLoopBuilder::<Signal>::with_user_event().build();
    let window = WindowBuilder::new()
        .with_title(app::SETTINGS_TITLE)
        .with_inner_size(LogicalSize::new(880.0, 640.0))
        .with_min_inner_size(LogicalSize::new(760.0, 520.0))
        .build(&event_loop);
    let Ok(window) = window else { return };
    let hwnd = window.hwnd() as HWND;
    unsafe {
        SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, app::app_icon(SM_CXICON) as isize);
        SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, app::app_icon(SM_CXSMICON) as isize);
    }

    let proxy = event_loop.create_proxy();
    let previews = start_preview_worker(event_loop.create_proxy());
    // Папка профиля WebView2 не должна появляться рядом с exe.
    let mut context = WebContext::new(Some(app::data_dir().join("webview")));
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_html(HTML)
        .with_background_color((15, 17, 21, 255))
        .with_navigation_handler(|url| url.starts_with("data:") || url == "about:blank")
        .with_ipc_handler(move |request| {
            let _ = proxy.send_event(Signal::Ui(request.into_body()));
        })
        .build(&window);
    let Ok(webview) = webview else {
        unsafe {
            MessageBoxW(
                hwnd,
                wide("Не удалось открыть настройки: нужен Microsoft Edge WebView2 Runtime.").as_ptr(),
                wide("HeadDot").as_ptr(),
                MB_ICONERROR,
            );
        }
        return;
    };

    let mut cfg = app::load_config();
    let mut list: GameCache = None;
    // Вид прицела, превью которого уже есть у страницы.
    let mut shown: Option<Preset> = None;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        let status = match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                *flow = ControlFlow::Exit;
                return;
            }
            Event::WindowEvent { event: WindowEvent::Focused(true), .. } => {
                // Пока окно было в фоне, оверлей мог поменять настройки горячими клавишами.
                cfg = app::load_config();
                list = None;
                String::new()
            }
            Event::UserEvent(Signal::Preview(frames)) => {
                let _ = webview.evaluate_script(&format!("window.preview&&window.preview({frames})"));
                return;
            }
            Event::UserEvent(Signal::Ui(message)) => {
                let Ok(message) = serde_json::from_str::<Value>(&message) else { return };
                if message["cmd"] == "ready" {
                    shown = None;
                    list = None;
                }
                let before = cfg.clone();
                let status = unsafe { handle(&mut cfg, &message, hwnd) };
                if cfg != before {
                    app::save_config(&cfg);
                    unsafe { notify_overlay() };
                }
                status
            }
            _ => return,
        };
        if let Some(look) = changed_look(&cfg, &mut shown) {
            let _ = previews.send(look);
        }
        let state = unsafe { state(&cfg, &status, &mut list) };
        let _ = webview.evaluate_script(&format!("window.apply&&window.apply({state})"));
    });
}

unsafe fn notify_overlay() {
    let overlay = FindWindowW(wide(app::MAIN_CLASS).as_ptr(), null());
    if !overlay.is_null() {
        PostMessageW(overlay, app::WM_RELOAD, 0, 0);
    }
}

/// Выполняет команду из интерфейса, возвращает текст для строки состояния.
unsafe fn handle(cfg: &mut Config, m: &Value, hwnd: HWND) -> String {
    let text = |key: &str| m[key].as_str().unwrap_or("").to_string();
    let index = m["i"].as_i64().unwrap_or(-1);
    let mut status = "";
    match m["cmd"].as_str().unwrap_or("") {
        "set" => set_field(cfg.preset_mut(), &text("key"), &m["value"]),
        "select" if (0..cfg.presets.len() as i64).contains(&index) => cfg.current = index as usize,
        "new" if cfg.can_add() => add(cfg, Preset { name: "Новый пресет".into(), ..Preset::default() }),
        "copy" if cfg.can_add() => {
            let mut p = cfg.preset().clone();
            p.name = format!("{} (копия)", p.name);
            p.games.clear();
            add(cfg, p);
        }
        "delete" if cfg.presets.len() > 1 => {
            cfg.presets.remove(cfg.current);
            cfg.current = cfg.current.min(cfg.presets.len() - 1);
        }
        "image" => {
            let filter = "Картинки и GIF (PNG, BMP, GIF, JPG)\0*.png;*.bmp;*.gif;*.jpg;*.jpeg\0";
            if let Some(path) = pick_file(hwnd, filter) {
                let p = cfg.preset_mut();
                p.image = path;
                p.shape = SHAPE_IMAGE;
                // Крестовые 8 px для картинки слишком мелко.
                p.nums[SIZE] = p.nums[SIZE].max(32);
            }
        }
        "copyCode" => {
            status = if clipboard_set(hwnd, &cfg.preset().to_code()) {
                "Код скопирован."
            } else {
                "Буфер обмена занят."
            };
        }
        "pasteCode" => match Preset::from_code(&clipboard_get(hwnd)) {
            Some(p) if cfg.can_add() => {
                add(cfg, p);
                status = "Пресет добавлен из кода.";
            }
            _ => status = "В буфере нет подходящего кода (он начинается с HD1-).",
        },
        "gifFps" => {
            let fps = m["value"].as_u64().unwrap_or(0) as u32;
            if GIF_FPS.contains(&fps) {
                cfg.gif_fps = fps;
            }
        }
        "onlyGames" => cfg.only_games = m["value"].as_bool().unwrap_or(true),
        "rmbHide" => cfg.rmb_hide = m["value"].as_bool().unwrap_or(false),
        "rmbDelay" => {
            cfg.rmb_delay = m["value"].as_u64().unwrap_or(0).min(MAX_RMB_DELAY.into()) as u32;
        }
        "hotkey" if (0..4).contains(&index) => {
            cfg.hotkeys[index as usize] = m["value"].as_u64().unwrap_or(0) as u16;
        }
        "gameToggle" => cfg.set_game_enabled(&text("exe"), m["value"].as_bool().unwrap_or(false)),
        "gamePreset" => {
            let exe = text("exe");
            cfg.unbind_game(&exe);
            if (0..cfg.presets.len() as i64).contains(&index) {
                let current = cfg.current;
                cfg.current = index as usize;
                cfg.bind_game(&exe);
                cfg.current = current;
            }
        }
        "gameAdd" => {
            if let Some(path) = pick_file(hwnd, "Программы (exe)\0*.exe\0") {
                let exe = detect::file_name(&path).to_lowercase();
                cfg.set_game_enabled(&exe, true);
                add_unique(&mut cfg.seen, exe);
            }
        }
        _ => {}
    }
    status.to_string()
}

fn add(cfg: &mut Config, p: Preset) {
    cfg.presets.push(p);
    cfg.current = cfg.presets.len() - 1;
}

fn set_field(p: &mut Preset, key: &str, value: &Value) {
    let number = value.as_i64().unwrap_or(0).clamp(-1000, 1000) as i32;
    match key {
        "name" => p.name = value.as_str().unwrap_or("").chars().filter(|c| !c.is_control()).take(60).collect(),
        "shape" => p.shape = number.clamp(0, SHAPE_IMAGE as i32) as u32,
        "color" | "ocolor" => {
            if let Some(Ok(rgb)) = value.as_str().map(|s| u32::from_str_radix(s, 16)) {
                if key == "color" {
                    p.color = rgb & 0xFFFFFF;
                } else {
                    p.outline_color = rgb & 0xFFFFFF;
                }
            }
        }
        _ => {
            if let Some(i) = NUMS.iter().position(|n| n.0 == key) {
                p.nums[i] = number.clamp(NUMS[i].1, NUMS[i].2);
            }
        }
    }
}

/// Игры для списка: из списка Windows (установленные), добавленные и замеченные.
fn game_list(cfg: &Config) -> Vec<Value> {
    let windows = games::known_to_windows();
    let mut names: Vec<(String, String)> = windows
        .iter()
        .filter(|path| !detect::never_game(path) && std::path::Path::new(path).exists())
        .map(|path| (detect::file_name(path).to_string(), path.clone()))
        .collect();
    for exe in cfg.extra.iter().chain(&cfg.seen).chain(&cfg.ignored) {
        names.push((exe.clone(), String::new()));
    }
    names.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    names.dedup_by(|a, b| a.0 == b.0);
    names
        .into_iter()
        .map(|(exe, path)| {
            json!({
                "exe": exe,
                "title": title(&exe, &path),
                "on": !cfg.ignored.contains(&exe),
                "preset": cfg.presets.iter().position(|p| p.has_game(&exe)).map_or(-1, |i| i as i64),
            })
        })
        .collect()
}

/// Название игры: папка в библиотеке, иначе имя exe.
fn title(exe: &str, path: &str) -> String {
    let folder = path
        .split_once(r"\steamapps\common\")
        .and_then(|(_, rest)| rest.split('\\').next());
    let name = folder.unwrap_or_else(|| exe.trim_end_matches(".exe"));
    let mut chars = name.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// Предел памяти на кадры превью: всё это уходит в страницу текстом.
const PREVIEW_BUDGET: usize = 8 << 20;
/// Поле превью 240 px, крупнее рисовать незачем.
const PREVIEW_SIZE: i32 = 240;

type Cache = Option<((String, usize), media::Source)>;

/// Прицел той же отрисовкой, что и на экране: кадры RGBA без предумножения.
unsafe fn preview(p: &Preset, cache: &mut Cache) -> Value {
    let mut p = p.clone();
    let mut source = None;
    if p.shape == SHAPE_IMAGE {
        p.nums[SIZE] = p.nums[SIZE].min(PREVIEW_SIZE);
        let key = (p.image.clone(), media::side_cap(p.nums[SIZE]));
        if cache.as_ref().map(|c| &c.0) != Some(&key) {
            *cache = media::load(&key.0, key.1).map(|s| (key, s));
        }
        source = cache.as_ref().map(|c| &c.1);
    }
    let art = render::art(&p, source, PREVIEW_BUDGET);
    let frames: Vec<Value> = art
        .frames
        .iter()
        .map(|(pixels, ms)| {
            let mut rgba = Vec::with_capacity(pixels.len() * 4);
            for &v in pixels {
                let a = v >> 24;
                for shift in [16, 8, 0] {
                    let c = if a == 0 { 0 } else { (v >> shift & 0xFF) * 255 / a };
                    rgba.push(c.min(255) as u8);
                }
                rgba.push(a as u8);
            }
            json!({ "side": art.side, "ms": ms, "rgba": base64(&rgba) })
        })
        .collect();
    Value::from(frames)
}

fn base64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let n = (0..3).fold(0u32, |n, i| n << 8 | *chunk.get(i).unwrap_or(&0) as u32);
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                TABLE[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// Вид прицела, если он изменился с прошлого раза.
fn changed_look(cfg: &Config, shown: &mut Option<Preset>) -> Option<Preset> {
    let look = cfg.preset().look();
    (shown.as_ref() != Some(&look)).then(|| {
        *shown = Some(look.clone());
        look
    })
}

/// Список игр и то, из чего он собран: реестр и диск не опрашиваются на каждый шаг ползунка.
type GameCache = Option<(Vec<String>, Vec<Value>)>;

fn cached_games<'a>(cfg: &Config, cache: &'a mut GameCache) -> &'a [Value] {
    let key: Vec<String> = [&cfg.extra, &cfg.seen, &cfg.ignored]
        .iter()
        .map(|list| list.join(","))
        .chain(cfg.presets.iter().map(|p| p.games.clone()))
        .collect();
    if cache.as_ref().map(|c| &c.0) != Some(&key) {
        *cache = None;
    }
    &cache.get_or_insert_with(|| (key, game_list(cfg))).1
}

unsafe fn state(cfg: &Config, status: &str, list: &mut GameCache) -> Value {
    let presets: Vec<Value> = cfg
        .presets
        .iter()
        .map(|p| {
            json!({
                "name": p.name,
                "shape": p.shape,
                "nums": p.nums,
                "color": format!("{:06X}", p.color),
                "ocolor": format!("{:06X}", p.outline_color),
                "image": detect::file_name(&p.image),
            })
        })
        .collect();
    json!({
        "alpha": cfg.preset().nums[OPACITY] as f32 / 100.0,
        "presets": presets,
        "current": cfg.current,
        "onlyGames": cfg.only_games,
        "rmbHide": cfg.rmb_hide,
        "rmbDelay": cfg.rmb_delay,
        "hotkeys": cfg.hotkeys,
        "games": cached_games(cfg, list),
        "gifFps": cfg.gif_fps,
        "status": status,
    })
}

unsafe fn pick_file(owner: HWND, filter: &str) -> Option<String> {
    let filter = wide(filter);
    let mut file = [0u16; 1024];
    let mut ofn: OPENFILENAMEW = std::mem::zeroed();
    ofn.lStructSize = size_of::<OPENFILENAMEW>() as u32;
    ofn.hwndOwner = owner;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = file.as_mut_ptr();
    ofn.nMaxFile = file.len() as u32;
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
    if GetOpenFileNameW(&mut ofn) == 0 {
        return None;
    }
    let len = file.iter().position(|&c| c == 0).unwrap_or(0);
    Some(String::from_utf16_lossy(&file[..len]))
}

const CF_UNICODE: u32 = 13;

unsafe fn clipboard_set(owner: HWND, text: &str) -> bool {
    if OpenClipboard(owner) == 0 {
        return false;
    }
    EmptyClipboard();
    let data = wide(text);
    let mem = GlobalAlloc(GMEM_MOVEABLE, data.len() * 2);
    let mut ok = false;
    if !mem.is_null() {
        let dst = GlobalLock(mem).cast::<u16>();
        if !dst.is_null() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), dst, data.len());
            GlobalUnlock(mem);
            ok = !SetClipboardData(CF_UNICODE, mem).is_null();
        }
        if !ok {
            windows_sys::Win32::Foundation::GlobalFree(mem);
        }
    }
    CloseClipboard();
    ok
}

unsafe fn clipboard_get(owner: HWND) -> String {
    if OpenClipboard(owner) == 0 {
        return String::new();
    }
    let mut text = String::new();
    let mem = GetClipboardData(CF_UNICODE);
    if !mem.is_null() {
        let src = GlobalLock(mem).cast::<u16>();
        if !src.is_null() {
            let max = GlobalSize(mem) / 2;
            let data = std::slice::from_raw_parts(src, max.min(4096));
            let len = data.iter().position(|&c| c == 0).unwrap_or(data.len());
            text = String::from_utf16_lossy(&data[..len]);
            GlobalUnlock(mem);
        }
    }
    CloseClipboard();
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_standard() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }

    #[test]
    fn ui_commands_are_validated() {
        let mut cfg = Config::default();
        let hwnd = std::ptr::null_mut();
        let mut run = |m: Value| unsafe { handle(&mut cfg, &m, hwnd) };
        run(json!({"cmd": "set", "key": "size", "value": 100000}));
        run(json!({"cmd": "set", "key": "color", "value": "ff0000"}));
        run(json!({"cmd": "select", "i": 99}));
        run(json!({"cmd": "gamePreset", "exe": "cs2.exe", "i": 2}));
        assert_eq!((cfg.preset().nums[SIZE], cfg.preset().color), (600, 0xFF0000));
        assert_eq!((cfg.current, cfg.preset_for_game("cs2.exe")), (0, Some(2)));
    }
}
