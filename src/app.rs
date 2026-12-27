//! Состояние программы, окно-оверлей, трей и горячие клавиши.

use crate::model::{add_unique, Config, Preset, DX, DY, OPACITY, SHAPE_IMAGE, SPEED};
use crate::{detect, games, render};
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Diagnostics::Debug::MessageBeep;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const WM_TRAY: u32 = WM_APP + 1;
pub const WM_SHOW_SETTINGS: u32 = WM_APP + 2;
pub const WM_RELOAD: u32 = WM_APP + 3;
/// Кадры картинки готовы в фоновом потоке.
const WM_ART: u32 = WM_APP + 4;
pub const MAIN_CLASS: &str = "HeadDotOverlay";
pub const SETTINGS_TITLE: &str = "HeadDot: настройки прицела";
const TIMER_RECHECK: usize = 1;
const TIMER_ANIM: usize = 2;
const TIMER_MOUSE: usize = 3;
const TIMER_RELOAD: usize = 4;
/// Как часто смотреть на правую кнопку, мс. Только пока прицел в игре.
const MOUSE_PERIOD: u32 = 25;
/// Предел памяти на кадры GIF.
const FRAME_BUDGET: usize = 64 << 20;
const MENU_SETTINGS: usize = 1;
const MENU_TOGGLE: usize = 2;
const MENU_EXIT: usize = 3;

pub struct App {
    pub cfg: Config,
    pub hwnd: HWND,
    windows_games: Vec<String>,
    /// Последний увиденный exe переднего плана: пресет меняем только при смене игры.
    last_exe: String,
    /// Центр экрана игры, None когда игры на переднем плане нет.
    game: Option<(i32, i32)>,
    /// Нарисованные кадры и пресет, из которого они получены.
    art: Option<(Preset, render::Art)>,
    /// Картинка, через которую кадры уходят в окно.
    screen: Option<render::Bitmap>,
    frame: usize,
    /// Начало анимации: кадр выбирается по времени, поэтому скорость точная при любой нагрузке.
    started: Instant,
    /// Что уже заказано фоновому потоку.
    requested: Option<Preset>,
    loader: mpsc::Sender<Preset>,
    loaded: mpsc::Receiver<(Preset, render::Art)>,
    drawn: Option<(Preset, i32, i32)>,
    /// Когда зажали правую кнопку.
    rmb_since: Option<Instant>,
    rmb_hidden: bool,
    taskbar_created: u32,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Вложенные вызовы (сообщения, пришедшие во время обработки) пропускаются.
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok()?.as_mut().map(f))
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn config_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_default();
    base.join("HeadDot").join("config.txt")
}

pub fn save_config(cfg: &Config) {
    let path = config_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Через временный файл, чтобы сбой не оставил обрезанные настройки.
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, cfg.to_text()).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}

pub fn data_dir() -> PathBuf {
    config_path().parent().map(PathBuf::from).unwrap_or_default()
}

pub fn load_config() -> Config {
    match std::fs::read_to_string(config_path()) {
        Ok(text) => Config::from_text(&text),
        Err(_) => Config::default(),
    }
}

impl App {
    pub fn save(&self) {
        save_config(&self.cfg);
    }

    /// Проверяет окно на переднем плане: игра ли это и какой для неё пресет.
    pub unsafe fn check_foreground(&mut self) {
        let fg = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(fg, &mut pid);
        if pid == std::process::id() {
            return;
        }
        let window = detect::inspect(fg);
        let exe = window
            .as_ref()
            .map(|w| detect::file_name(&w.path).to_lowercase())
            .unwrap_or_default();
        let bound = self.cfg.preset_for_game(&exe);
        if exe != self.last_exe {
            // Список Windows пополняется при запуске новых игр.
            self.windows_games = games::known_to_windows();
        }
        let game = window.filter(|w| detect::is_game(&w.path, &self.windows_games, &self.cfg));
        if exe != self.last_exe {
            let before = (self.cfg.current, self.cfg.seen.len());
            if game.is_some() {
                add_unique(&mut self.cfg.seen, exe.clone());
                self.cfg.current = bound.unwrap_or(self.cfg.current);
            }
            if before != (self.cfg.current, self.cfg.seen.len()) {
                self.save();
            }
            self.last_exe = exe;
        }
        self.game = game.map(|w| w.center);
        self.refresh();
    }

    /// Приводит оверлей в соответствие с состоянием. Если ничего не изменилось, не рисует.
    pub unsafe fn refresh(&mut self) {
        let visible = self.cfg.enabled && (!self.cfg.only_games || self.game.is_some());
        if !visible {
            ShowWindow(self.hwnd, SW_HIDE);
            KillTimer(self.hwnd, TIMER_ANIM);
            KillTimer(self.hwnd, TIMER_MOUSE);
            self.rmb_since = None;
            self.rmb_hidden = false;
            self.drawn = None;
            return;
        }
        if self.cfg.rmb_hide {
            SetTimer(self.hwnd, TIMER_MOUSE, MOUSE_PERIOD, None);
        } else {
            KillTimer(self.hwnd, TIMER_MOUSE);
            self.rmb_since = None;
            self.rmb_hidden = false;
        }
        self.load_art();
        if self.art.is_none() {
            return;
        }
        let (cx, cy) = self.game.unwrap_or_else(|| {
            (GetSystemMetrics(SM_CXSCREEN) / 2, GetSystemMetrics(SM_CYSCREEN) / 2)
        });
        let p = self.cfg.preset();
        let key = (p.clone(), cx, cy);
        if self.drawn.as_ref() != Some(&key) {
            self.drawn = Some(key);
            self.present();
            self.schedule();
        } else if IsWindowVisible(self.hwnd) != 0 && is_above(self.hwnd, GetForegroundWindow()) {
            // Ничего не изменилось: лишний раз окно не трогаем, чтобы не дёргать кадр игры.
            return;
        }
        if self.rmb_hidden {
            ShowWindow(self.hwnd, SW_HIDE);
            return;
        }
        // Игры любят перекрывать чужие окна, поэтому каждый раз поднимаем оверлей наверх.
        SetWindowPos(
            self.hwnd,
            HWND_TOPMOST,
            0, 0, 0, 0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }

    /// Следит, чтобы кадры соответствовали пресету. Фигуры рисуются сразу, картинки в фоне:
    /// большая GIF читается долго, а окно не должно замирать.
    unsafe fn load_art(&mut self) {
        while let Ok((look, art)) = self.loaded.try_recv() {
            if self.requested.as_ref() == Some(&look) {
                self.requested = None;
            }
            self.set_art(look, art);
        }
        let look = self.cfg.preset().look();
        if self.art.as_ref().is_some_and(|a| a.0 == look) {
            return;
        }
        if look.shape != SHAPE_IMAGE {
            let art = render::load_art(&look, 0);
            self.set_art(look, art);
        } else if self.requested.as_ref() != Some(&look) && self.loader.send(look.clone()).is_ok() {
            self.requested = Some(look);
        }
    }

    unsafe fn set_art(&mut self, look: Preset, art: render::Art) {
        self.screen = render::blank(art.side);
        self.art = Some((look, art));
        self.started = Instant::now();
        self.frame = 0;
        self.drawn = None;
    }

    /// Выводит текущий кадр.
    unsafe fn present(&mut self) {
        let (Some((p, cx, cy)), Some((_, art)), Some(img)) = (&self.drawn, &self.art, &self.screen)
        else {
            return;
        };
        let Some(frame) = art.frames.get(self.frame) else { return };
        img.copy_from(&frame.0);
        let pos = POINT {
            x: cx - img.side / 2 + p.nums[DX],
            y: cy - img.side / 2 + p.nums[DY],
        };
        let size = SIZE { cx: img.side, cy: img.side };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (p.nums[OPACITY] * 255 / 100) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        UpdateLayeredWindow(
            self.hwnd, null_mut(), &pos, &size, img.dc, &src, 0, &blend, ULW_ALPHA,
        );
    }

    /// Таймер нужен только анимации.
    unsafe fn schedule(&self) {
        if self.art.as_ref().is_some_and(|a| a.1.frames.len() > 1) {
            SetTimer(self.hwnd, TIMER_ANIM, timer_period(self.cfg.gif_fps), None);
        } else {
            KillTimer(self.hwnd, TIMER_ANIM);
        }
    }

    unsafe fn next_frame(&mut self) {
        let (Some((p, ..)), Some((_, art))) = (&self.drawn, &self.art) else { return };
        let elapsed = self.started.elapsed().as_millis() as u64;
        let index = frame_at(art.frames.iter().map(|f| f.1), elapsed, p.nums[SPEED]);
        if index != self.frame && !self.rmb_hidden {
            self.frame = index;
            self.present();
        }
    }

    unsafe fn check_mouse(&mut self) {
        // Кнопки могут быть поменяны местами в настройках Windows.
        let button = if GetSystemMetrics(SM_SWAPBUTTON) != 0 { VK_LBUTTON } else { VK_RBUTTON };
        let pressed = GetAsyncKeyState(button as i32) < 0;
        let delay = Duration::from_millis(self.cfg.rmb_delay.into());
        let hidden = held_long_enough(pressed, &mut self.rmb_since, Instant::now(), delay);
        if hidden == self.rmb_hidden {
            return;
        }
        self.rmb_hidden = hidden;
        if hidden {
            ShowWindow(self.hwnd, SW_HIDE);
        } else {
            self.refresh();
        }
    }

    pub unsafe fn register_hotkeys(&mut self) {
        for (i, &h) in self.cfg.hotkeys.iter().enumerate() {
            let id = i as i32 + 1;
            UnregisterHotKey(self.hwnd, id);
            let vk = (h & 0xFF) as u32;
            if vk == 0 {
                continue;
            }
            let flags = h >> 8;
            let mut mods = MOD_NOREPEAT;
            if flags & 1 != 0 {
                mods |= MOD_SHIFT;
            }
            if flags & 2 != 0 {
                mods |= MOD_CONTROL;
            }
            if flags & 4 != 0 {
                mods |= MOD_ALT;
            }
            RegisterHotKey(self.hwnd, id, mods, vk);
        }
    }

    unsafe fn hotkey(&mut self, id: usize) {
        let n = self.cfg.presets.len();
        match id {
            1 => self.cfg.enabled = !self.cfg.enabled,
            2 => self.cfg.current = (self.cfg.current + 1) % n,
            3 => self.cfg.current = (self.cfg.current + n - 1) % n,
            4 => {
                let fg = GetForegroundWindow();
                let Some(w) = detect::inspect(fg) else { return };
                let exe = detect::file_name(&w.path).to_lowercase();
                let mut pid = 0;
                GetWindowThreadProcessId(fg, &mut pid);
                if exe.is_empty() || pid == std::process::id() {
                    MessageBeep(MB_ICONWARNING);
                    return;
                }
                self.cfg.set_game_enabled(&exe, true);
                add_unique(&mut self.cfg.seen, exe.clone());
                self.cfg.bind_game(&exe);
                self.game = Some(w.center);
                self.last_exe = exe;
                MessageBeep(MB_OK);
            }
            _ => return,
        }
        self.refresh();
        self.save();
    }

    unsafe fn tray(&self, action: u32) {
        let mut data: NOTIFYICONDATAW = std::mem::zeroed();
        data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        data.hWnd = self.hwnd;
        data.uID = 1;
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        data.uCallbackMessage = WM_TRAY;
        data.hIcon = app_icon(SM_CXSMICON);
        for (dst, src) in data.szTip.iter_mut().zip(wide("HeadDot: прицел поверх игр")) {
            *dst = src;
        }
        Shell_NotifyIconW(action, &data);
    }
}

/// Стоит ли окно `top` выше окна `other` на экране.
unsafe fn is_above(top: HWND, other: HWND) -> bool {
    let mut h = GetWindow(other, GW_HWNDPREV);
    while !h.is_null() && h != top {
        h = GetWindow(h, GW_HWNDPREV);
    }
    h == top
}

/// Значок из ресурсов exe, `metric` это нужный размер: SM_CXSMICON или SM_CXICON.
pub unsafe fn app_icon(metric: SYSTEM_METRICS_INDEX) -> HICON {
    let side = GetSystemMetrics(metric);
    let instance = GetModuleHandleW(null());
    // Ресурс с номером 1 из assets/app.rc. LR_SHARED: система сама хранит и освобождает значок.
    let icon = LoadImageW(instance, 1 as _, IMAGE_ICON, side, side, LR_SHARED);
    if icon.is_null() {
        LoadIconW(null_mut(), IDI_APPLICATION)
    } else {
        icon as HICON
    }
}

/// Окно настроек живёт в отдельном процессе: после закрытия от него ничего не остаётся.
unsafe fn open_settings() {
    let existing = settings_window();
    if !existing.is_null() {
        ShowWindow(existing, SW_RESTORE);
        SetForegroundWindow(existing);
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Ok(child) = std::process::Command::new(exe).arg("--settings-ui").spawn() {
            AllowSetForegroundWindow(child.id());
        }
    }
}

pub unsafe fn settings_window() -> HWND {
    FindWindowW(null(), wide(SETTINGS_TITLE).as_ptr())
}

unsafe fn tray_menu(hwnd: HWND) {
    let Some(enabled) = with_app(|a| a.cfg.enabled) else { return };
    let menu = CreatePopupMenu();
    let check = if enabled { MF_CHECKED } else { 0 };
    AppendMenuW(menu, MF_STRING, MENU_SETTINGS, wide("Настройки").as_ptr());
    AppendMenuW(menu, MF_STRING | check, MENU_TOGGLE, wide("Прицел включён").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING, MENU_EXIT, wide("Выход").as_ptr());
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, pt.x, pt.y, 0, hwnd, null());
    DestroyMenu(menu);
    match cmd as usize {
        MENU_SETTINGS => open_settings(),
        MENU_TOGGLE => {
            with_app(|a| a.hotkey(1));
        }
        MENU_EXIT => {
            let settings = settings_window();
            if !settings.is_null() {
                PostMessageW(settings, WM_CLOSE, 0, 0);
            }
            DestroyWindow(hwnd);
        }
        _ => {}
    }
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => match lp as u32 {
            WM_RBUTTONUP => tray_menu(hwnd),
            WM_LBUTTONUP => open_settings(),
            _ => {}
        },
        WM_SHOW_SETTINGS => open_settings(),
        // Пока крутят ползунок, запросы идут подряд: перечитываем один раз после паузы,
        // иначе большая GIF готовилась бы на каждый шаг.
        WM_RELOAD => {
            SetTimer(hwnd, TIMER_RELOAD, 300, None);
        }
        WM_TIMER if wp == TIMER_RELOAD => {
            KillTimer(hwnd, TIMER_RELOAD);
            with_app(|a| {
                let cfg = load_config();
                let keys_changed = cfg.hotkeys != a.cfg.hotkeys;
                a.cfg = cfg;
                if keys_changed {
                    a.register_hotkeys();
                }
                a.last_exe.clear();
                a.drawn = None;
                a.check_foreground();
                a.refresh();
            });
        }
        WM_ART => {
            with_app(|a| a.refresh());
        }
        WM_HOTKEY => {
            with_app(|a| a.hotkey(wp));
        }
        WM_TIMER => {
            with_app(|a| {
                if wp == TIMER_MOUSE {
                    a.check_mouse();
                } else if wp == TIMER_ANIM {
                    a.next_frame();
                } else {
                    a.check_foreground();
                }
            });
        }
        WM_DISPLAYCHANGE => {
            with_app(|a| {
                a.drawn = None;
                a.check_foreground();
            });
        }
        WM_DESTROY => {
            with_app(|a| {
                a.tray(NIM_DELETE);
            });
            PostQuitMessage(0);
        }
        _ => {
            if with_app(|a| msg == a.taskbar_created) == Some(true) {
                // Проводник перезапустился: значок в трее нужно добавить заново.
                with_app(|a| a.tray(NIM_ADD));
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
    }
    0
}

unsafe extern "system" fn on_foreground(
    _: HWINEVENTHOOK, _: u32, _: HWND, _: i32, _: i32, _: u32, _: u32,
) {
    with_app(|a| {
        a.drawn = None;
        a.check_foreground();
    });
}

pub unsafe fn run(show_settings: bool) {
    let instance = GetModuleHandleW(null());
    let class = wide(MAIN_CLASS);
    let mut wc: WNDCLASSW = std::mem::zeroed();
    wc.lpfnWndProc = Some(overlay_proc);
    wc.hInstance = instance;
    wc.lpszClassName = class.as_ptr();
    RegisterClassW(&wc);
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class.as_ptr(),
        wide("HeadDot").as_ptr(),
        WS_POPUP,
        0, 0, 1, 1,
        null_mut(), null_mut(), instance, null(),
    );
    if hwnd.is_null() {
        return;
    }

    let (loader, requests) = mpsc::channel::<Preset>();
    let (results, loaded) = mpsc::channel();
    let target = hwnd as usize;
    std::thread::spawn(move || {
        while let Ok(mut look) = requests.recv() {
            // Пока читали прошлую картинку, могли выбрать другую: берём последнюю.
            while let Ok(newer) = requests.try_recv() {
                look = newer;
            }
            let art = unsafe { render::load_art(&look, FRAME_BUDGET) };
            if results.send((look, art)).is_err() {
                break;
            }
            unsafe { PostMessageW(target as HWND, WM_ART, 0, 0) };
        }
    });

    let first_run = !config_path().exists();
    let mut app = App {
        cfg: load_config(),
        hwnd,
        windows_games: games::known_to_windows(),
        last_exe: String::new(),
        game: None,
        art: None,
        screen: None,
        frame: 0,
        started: Instant::now(),
        requested: None,
        loader,
        loaded,
        drawn: None,
        rmb_since: None,
        rmb_hidden: false,
        taskbar_created: RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
    };
    app.register_hotkeys();
    app.tray(NIM_ADD);
    APP.with(|a| *a.borrow_mut() = Some(app));

    // Смена окна приходит событием, без опроса.
    SetWinEventHook(
        EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, null_mut(), Some(on_foreground),
        0, 0, WINEVENT_OUTOFCONTEXT,
    );
    // Редкая проверка на случай, когда игра сменила размер окна без смены фокуса.
    SetTimer(hwnd, TIMER_RECHECK, 2000, None);
    with_app(|a| a.check_foreground());

    if show_settings || first_run {
        if first_run {
            with_app(|a| a.save());
        }
        open_settings();
    }

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

/// Какой кадр показывать через `elapsed` мс после начала при скорости `speed` процентов.
/// Если перерисовка реже кадров, лишние пропускаются, а темп сохраняется.
fn frame_at(durations: impl Iterator<Item = u32> + Clone, elapsed: u64, speed: i32) -> usize {
    let total: u64 = durations.clone().map(u64::from).sum();
    if total == 0 {
        return 0;
    }
    let mut left = elapsed * speed.max(1) as u64 / 100 % total;
    for (i, ms) in durations.enumerate() {
        if left < u64::from(ms) {
            return i;
        }
        left -= u64::from(ms);
    }
    0
}

/// Период таймера. Windows округляет его вверх до шага в 15,6 мс, отсюда запас.
fn timer_period(fps: u32) -> u32 {
    (1000 / fps.max(1)).saturating_sub(5).max(10)
}

/// Держат ли кнопку не меньше `delay`. `since` помнит момент нажатия.
fn held_long_enough(pressed: bool, since: &mut Option<Instant>, now: Instant, delay: Duration) -> bool {
    if !pressed {
        *since = None;
        return false;
    }
    now.duration_since(*since.get_or_insert(now)) >= delay
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_follows_time_and_speed() {
        let at = |elapsed, speed| frame_at([100u32; 10].into_iter(), elapsed, speed);
        assert_eq!((at(0, 100), at(250, 100), at(1050, 100)), (0, 2, 0));
        // Ускорение в 5 раз перескакивает через кадры.
        assert_eq!((at(33, 500), at(66, 500), at(99, 500)), (1, 3, 4));
        assert_eq!(at(400, 25), 1);
        assert_eq!(frame_at([0u32].into_iter(), 500, 100), 0);
        assert_eq!((timer_period(15), timer_period(30), timer_period(60)), (61, 28, 11));
    }

    #[test]
    fn hides_only_after_delay_and_returns_at_once() {
        let (mut since, start) = (None, Instant::now());
        let ms = Duration::from_millis;
        let delay = ms(100);
        assert!(!held_long_enough(true, &mut since, start, delay));
        assert!(!held_long_enough(true, &mut since, start + ms(90), delay));
        assert!(held_long_enough(true, &mut since, start + ms(100), delay));
        assert!(!held_long_enough(false, &mut since, start + ms(110), delay));
        // Новое нажатие отсчитывается заново.
        assert!(!held_long_enough(true, &mut since, start + ms(120), delay));
        assert!(held_long_enough(true, &mut None, start, ms(0)));
    }
}
