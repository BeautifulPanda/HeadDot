//! Пресеты, файл настроек и код обмена. Без WinAPI, поэтому легко тестируется.

use std::fmt::Write as _;

#[cfg(test)]
pub const SHAPES: [&str; 6] = [
    "Крест",
    "Крест с точкой",
    "Точка",
    "Круг",
    "Т-образный",
    "Своя картинка",
];
pub const SHAPE_CROSS: u32 = 0;
pub const SHAPE_CROSS_DOT: u32 = 1;
pub const SHAPE_DOT: u32 = 2;
pub const SHAPE_CIRCLE: u32 = 3;
pub const SHAPE_T: u32 = 4;
pub const SHAPE_IMAGE: u32 = 5;

/// Числовые поля пресета: ключ в файле, минимум, максимум.
pub const NUMS: [(&str, i32, i32); 10] = [
    ("size", 1, 600),
    ("thick", 1, 40),
    ("gap", 0, 100),
    ("dot", 1, 60),
    ("outline", 0, 10),
    ("opacity", 10, 100),
    ("dx", -200, 200),
    ("dy", -200, 200),
    // 0: фон картинки не трогаем.
    ("bg", 0, 100),
    // Скорость GIF в процентах.
    ("speed", 25, 500),
];
pub const SIZE: usize = 0;
pub const THICK: usize = 1;
pub const GAP: usize = 2;
pub const DOT: usize = 3;
pub const OUTLINE: usize = 4;
pub const OPACITY: usize = 5;
pub const DX: usize = 6;
pub const DY: usize = 7;
pub const BG: usize = 8;
pub const SPEED: usize = 9;

const CODE_PREFIX: &str = "HD1-";
const MAX_CODE_LEN: usize = 1000;
const MAX_PRESETS: usize = 100;
pub const MAX_RMB_DELAY: u32 = 2000;
/// Варианты плавности GIF, кадров в секунду.
pub const GIF_FPS: [u32; 3] = [15, 30, 60];

#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub shape: u32,
    pub nums: [i32; 10],
    /// 0xRRGGBB
    pub color: u32,
    pub outline_color: u32,
    pub image: String,
    /// Имена exe через запятую, при запуске которых включается этот пресет.
    pub games: String,
}

impl Default for Preset {
    fn default() -> Self {
        Preset {
            name: "Зелёный крест".into(),
            shape: SHAPE_CROSS,
            nums: [8, 2, 4, 4, 1, 100, 0, 0, 0, 100],
            color: 0x00FF40,
            outline_color: 0x000000,
            image: String::new(),
            games: String::new(),
        }
    }
}

impl Preset {
    fn set(&mut self, key: &str, val: &str) {
        match key {
            "name" => self.name = val.chars().take(60).collect(),
            "shape" => {
                if let Ok(v) = val.parse::<u32>() {
                    self.shape = v.min(SHAPE_IMAGE);
                }
            }
            "color" => {
                if let Ok(v) = u32::from_str_radix(val, 16) {
                    self.color = v & 0xFFFFFF;
                }
            }
            "ocolor" => {
                if let Ok(v) = u32::from_str_radix(val, 16) {
                    self.outline_color = v & 0xFFFFFF;
                }
            }
            "image" => self.image = val.to_string(),
            "games" => self.games = val.to_string(),
            _ => {
                if let Some(i) = NUMS.iter().position(|n| n.0 == key) {
                    if let Ok(v) = val.parse::<i32>() {
                        self.nums[i] = v.clamp(NUMS[i].1, NUMS[i].2);
                    }
                }
            }
        }
    }

    fn fields(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![
            ("name", one_line(&self.name)),
            ("shape", self.shape.to_string()),
            ("color", format!("{:06X}", self.color)),
            ("ocolor", format!("{:06X}", self.outline_color)),
        ];
        for (i, n) in NUMS.iter().enumerate() {
            out.push((n.0, self.nums[i].to_string()));
        }
        out
    }

    /// Только то, что влияет на сами кадры: без имени, игр, смещения, прозрачности и скорости.
    pub fn look(&self) -> Preset {
        let mut look = self.clone();
        look.name.clear();
        look.games.clear();
        for i in [OPACITY, DX, DY, SPEED] {
            look.nums[i] = 0;
        }
        look
    }

    pub fn has_game(&self, exe: &str) -> bool {
        !exe.is_empty()
            && self
                .games
                .split(',')
                .any(|g| g.trim().eq_ignore_ascii_case(exe))
    }

    /// Код обмена. Путь к картинке и список игр не передаются: они личные для ПК.
    pub fn to_code(&self) -> String {
        let body = self
            .fields()
            .iter()
            .map(|(k, v)| format!("{k}={}", v.replace(';', ",")))
            .collect::<Vec<_>>()
            .join(";");
        format!("{CODE_PREFIX}{}", b64_encode(body.as_bytes()))
    }

    pub fn from_code(code: &str) -> Option<Preset> {
        let code = code.trim();
        if code.len() > MAX_CODE_LEN {
            return None;
        }
        let bytes = b64_decode(code.strip_prefix(CODE_PREFIX)?)?;
        let body = String::from_utf8(bytes).ok()?;
        let mut p = Preset::default();
        let mut seen_shape = false;
        for pair in body.split(';') {
            let (k, v) = pair.split_once('=')?;
            // Из чужого кода не берём пути и имена программ.
            if k == "image" || k == "games" {
                continue;
            }
            seen_shape |= k == "shape";
            p.set(k, &one_line(v));
        }
        seen_shape.then_some(p)
    }
}

/// Горячая клавиша в формате элемента msctls_hotkey32: младший байт VK, старший флаги.
pub type Hotkey = u16;

pub const HOTKEY_NAMES: [(&str, &str); 4] = [
    ("hk_toggle", "Показать/скрыть"),
    ("hk_next", "Следующий пресет"),
    ("hk_prev", "Предыдущий пресет"),
    ("hk_bind", "Привязать к игре"),
];

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub presets: Vec<Preset>,
    pub current: usize,
    pub only_games: bool,
    pub enabled: bool,
    /// Прятать прицел, пока зажата правая кнопка мыши.
    pub rmb_hide: bool,
    /// Через сколько миллисекунд удержания прятать.
    pub rmb_delay: u32,
    pub gif_fps: u32,
    pub hotkeys: [Hotkey; 4],
    /// Игры, добавленные пользователем (имена exe в нижнем регистре).
    pub extra: Vec<String>,
    /// Игры, где прицел выключен.
    pub ignored: Vec<String>,
    /// Игры, которые уже определялись, чтобы показать их в списке.
    pub seen: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        let dot = Preset {
            name: "Красная точка".into(),
            shape: SHAPE_DOT,
            color: 0xFF2020,
            ..Preset::default()
        };
        let circle = Preset {
            name: "Голубой круг".into(),
            shape: SHAPE_CIRCLE,
            color: 0x00E5FF,
            ..Preset::default()
        };
        Config {
            presets: vec![Preset::default(), dot, circle],
            current: 0,
            only_games: true,
            enabled: true,
            rmb_hide: false,
            rmb_delay: 150,
            gif_fps: 30,
            // Ctrl+Alt (0x06), для PageDown/PageUp ещё флаг расширенной клавиши (0x08).
            hotkeys: [0x0658, 0x0E22, 0x0E21, 0x0647],
            extra: Vec::new(),
            ignored: Vec::new(),
            seen: Vec::new(),
        }
    }
}

impl Config {
    pub fn to_text(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(s, "current={}", self.current);
        let _ = writeln!(s, "only_games={}", self.only_games as u8);
        let _ = writeln!(s, "enabled={}", self.enabled as u8);
        let _ = writeln!(s, "rmb_hide={}", self.rmb_hide as u8);
        let _ = writeln!(s, "rmb_delay={}", self.rmb_delay);
        let _ = writeln!(s, "gif_fps={}", self.gif_fps);
        for (i, h) in HOTKEY_NAMES.iter().enumerate() {
            let _ = writeln!(s, "{}={}", h.0, self.hotkeys[i]);
        }
        for (key, list) in [("extra", &self.extra), ("ignored", &self.ignored), ("seen", &self.seen)] {
            let _ = writeln!(s, "{key}={}", one_line(&list.join(",")));
        }
        for p in &self.presets {
            s.push_str("[preset]\n");
            for (k, v) in p.fields() {
                let _ = writeln!(s, "{k}={v}");
            }
            let _ = writeln!(s, "image={}", one_line(&p.image));
            let _ = writeln!(s, "games={}", one_line(&p.games));
        }
        s
    }

    pub fn from_text(text: &str) -> Config {
        let mut c = Config::default();
        let mut presets: Vec<Preset> = Vec::new();
        let mut in_preset = false;
        for line in text.trim_start_matches('\u{feff}').lines() {
            if line.trim() == "[preset]" {
                if presets.len() == MAX_PRESETS {
                    break;
                }
                presets.push(Preset::default());
                in_preset = true;
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            if in_preset {
                if let Some(p) = presets.last_mut() {
                    p.set(k, v);
                }
                continue;
            }
            match k {
                "current" => c.current = v.parse().unwrap_or(0),
                "only_games" => c.only_games = v != "0",
                "enabled" => c.enabled = v != "0",
                "rmb_hide" => c.rmb_hide = v != "0",
                "gif_fps" => c.gif_fps = v.parse().ok().filter(|f| GIF_FPS.contains(f)).unwrap_or(c.gif_fps),
                "rmb_delay" => c.rmb_delay = v.parse().unwrap_or(c.rmb_delay).min(MAX_RMB_DELAY),
                "extra" => c.extra = split_list(v),
                "ignored" => c.ignored = split_list(v),
                "seen" => c.seen = split_list(v),
                _ => {
                    if let Some(i) = HOTKEY_NAMES.iter().position(|h| h.0 == k) {
                        c.hotkeys[i] = v.parse().unwrap_or(c.hotkeys[i]);
                    }
                }
            }
        }
        if !presets.is_empty() {
            c.presets = presets;
        }
        c.current = c.current.min(c.presets.len() - 1);
        c
    }

    pub fn preset(&self) -> &Preset {
        &self.presets[self.current]
    }

    pub fn preset_mut(&mut self) -> &mut Preset {
        &mut self.presets[self.current]
    }

    pub fn preset_for_game(&self, exe: &str) -> Option<usize> {
        // Если игра привязана к нескольким пресетам, не уводим с уже выбранного.
        if self.preset().has_game(exe) {
            return Some(self.current);
        }
        self.presets.iter().position(|p| p.has_game(exe))
    }

    pub fn can_add(&self) -> bool {
        self.presets.len() < MAX_PRESETS
    }

    pub fn set_game_enabled(&mut self, exe: &str, on: bool) {
        let exe = exe.to_lowercase();
        if exe.is_empty() || exe.contains(',') {
            return;
        }
        self.ignored.retain(|g| *g != exe);
        if on {
            add_unique(&mut self.extra, exe);
        } else {
            self.extra.retain(|g| *g != exe);
            add_unique(&mut self.seen, exe.clone());
            add_unique(&mut self.ignored, exe);
        }
    }

    pub fn unbind_game(&mut self, exe: &str) {
        for p in &mut self.presets {
            p.games = split_list(&p.games)
                .into_iter()
                .filter(|g| !g.eq_ignore_ascii_case(exe))
                .collect::<Vec<_>>()
                .join(",");
        }
    }

    /// Привязывает игру к текущему пресету и убирает из остальных.
    pub fn bind_game(&mut self, exe: &str) {
        if exe.is_empty() || exe.contains(',') {
            return;
        }
        let current = self.current;
        for (i, p) in self.presets.iter_mut().enumerate() {
            let mut games: Vec<&str> = p
                .games
                .split(',')
                .map(str::trim)
                .filter(|g| !g.is_empty() && !g.eq_ignore_ascii_case(exe))
                .collect();
            if i == current {
                games.push(exe);
            }
            p.games = games.join(",");
        }
    }
}

fn split_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(String::from)
        .collect()
}

pub fn add_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn one_line(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn b64_encode(data: &[u8]) -> String {
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let mut n = 0u32;
        for i in 0..3 {
            n = (n << 8) | *chunk.get(i).unwrap_or(&0) as u32;
        }
        for i in 0..=chunk.len() {
            out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let (mut acc, mut bits, mut out) = (0u32, 0, Vec::new());
    for c in s.bytes() {
        let v = B64.iter().position(|&b| b == c)? as u32;
        acc = (acc << 6 | v) & 0xFFFFFF;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_roundtrip_drops_personal_fields() {
        let mut p = Preset {
            name: "Снайпер; = 1".into(),
            shape: SHAPE_T,
            color: 0x123456,
            image: r"C:\a.png".into(),
            games: "game.exe".into(),
            ..Preset::default()
        };
        p.nums[DX] = -15;
        let got = Preset::from_code(&format!("  {}\n", p.to_code())).unwrap();
        assert_eq!(got.name, "Снайпер, = 1");
        assert_eq!((got.shape, got.color, got.nums), (p.shape, p.color, p.nums));
        assert!(got.image.is_empty() && got.games.is_empty());
    }

    #[test]
    fn bad_codes_are_rejected() {
        for bad in ["", "HD1-", "HD1-!!!", "hello", "HD1-AAAA"] {
            assert_eq!(Preset::from_code(bad), None, "{bad}");
        }
        assert_eq!(Preset::from_code(&"HD1-".repeat(1000)), None);
    }

    #[test]
    fn foreign_code_cannot_set_paths_and_is_clamped() {
        let code = format!("HD1-{}", b64_encode(br"shape=99;size=100000;image=\\host\x.png"));
        let p = Preset::from_code(&code).unwrap();
        assert_eq!((p.shape, p.nums[SIZE]), (SHAPE_IMAGE, 600));
        assert!(p.image.is_empty());
    }

    #[test]
    fn config_roundtrip_and_broken_file() {
        let mut c = Config::default();
        c.current = 2;
        c.only_games = false;
        c.rmb_hide = true;
        c.rmb_delay = 300;
        c.gif_fps = 60;
        c.hotkeys[1] = 0x0270;
        c.presets[1].games = "a.exe,b.exe".into();
        c.presets[1].image = r"C:\pic = 1.png".into();
        c.set_game_enabled("a.exe", true);
        c.set_game_enabled("B.exe", false);
        assert_eq!(Config::from_text(&c.to_text()), c);
        assert_eq!(Config::from_text("мусор\ncurrent=50"), Config {
            current: 2,
            ..Config::default()
        });
    }

    #[test]
    fn bind_game_moves_between_presets() {
        let mut c = Config::default();
        c.bind_game("cs2.exe");
        assert_eq!(c.preset_for_game("CS2.EXE"), Some(0));
        c.current = 1;
        c.bind_game("cs2.exe");
        c.current = 0;
        assert_eq!(c.preset_for_game("cs2.exe"), Some(1));
        assert_eq!(c.preset_for_game("other.exe"), None);
        assert_eq!(c.preset_for_game(""), None);
    }
}
