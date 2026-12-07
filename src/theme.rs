//! Темы оформления: новогодняя, зимняя, весенняя, летняя, осенняя, классическая.
//! При первом запуске тема выбирается по дате, дальше — та, что выбрана.

use crate::util::Date;

pub struct Theme {
    pub key: &'static str,
    pub label: &'static str,
    pub bg: u32,
    pub card: u32,
    pub line: u32,
    pub title: u32,
    pub btn: u32,
    pub sym: &'static str,
    pub sym_col: u32,
    pub up: u32,
    /// номер иконки в ресурсах exe
    pub icon: u16,
    /// меню: фон, текст, подсветка пункта, линии, акцент (галочки)
    pub m_bg: u32,
    pub m_fg: u32,
    pub m_hover: u32,
    pub m_line: u32,
    pub m_acc: u32,
}

impl Theme {
    /// Сезонная тема: символ на виджете, шапка с гирляндой в меню и окнах.
    pub fn festive(&self) -> bool {
        matches!(self.key, "ny" | "winter" | "spring" | "summer" | "autumn")
    }
}

pub const THEMES: [Theme; 7] = [
    Theme { key: "ny", label: "Новогодняя ❄", bg: 0x0b1426, card: 0x13213a, line: 0x22375c, title: 0x90caf9,
            btn: 0x1b2d4d, sym: "❄", sym_col: 0xb3e5fc, up: 0xff8a80, icon: 101,
            m_bg: 0x101d33, m_fg: 0xf2f6ff, m_hover: 0xb71c1c, m_line: 0x24406b, m_acc: 0xffd54f },
    Theme { key: "winter", label: "Зимняя", bg: 0x0d1726, card: 0x152338, line: 0x243a5a, title: 0xb3e5fc,
            btn: 0x1c3050, sym: "❄", sym_col: 0xe1f5fe, up: 0x81d4fa, icon: 102,
            m_bg: 0x122033, m_fg: 0xeef6ff, m_hover: 0x1e5a8c, m_line: 0x2a4468, m_acc: 0x81d4fa },
    Theme { key: "spring", label: "Весенняя", bg: 0x10201a, card: 0x172d24, line: 0x284a3a, title: 0xf8bbd0,
            btn: 0x1f3d30, sym: "✿", sym_col: 0xf8bbd0, up: 0xf48fb1, icon: 103,
            m_bg: 0x142a20, m_fg: 0xf1f8e9, m_hover: 0xad1457, m_line: 0x2e5442, m_acc: 0xf48fb1 },
    Theme { key: "summer", label: "Летняя", bg: 0x0c1c2b, card: 0x12293f, line: 0x1f4466, title: 0xffe082,
            btn: 0x18385a, sym: "☀", sym_col: 0xffd54f, up: 0xffab91, icon: 104,
            m_bg: 0x10253a, m_fg: 0xfffde7, m_hover: 0xef6c00, m_line: 0x25507a, m_acc: 0xffd54f },
    Theme { key: "autumn", label: "Осенняя", bg: 0x1c130d, card: 0x2a1c12, line: 0x4a321f, title: 0xffcc80,
            btn: 0x3a2617, sym: "☂", sym_col: 0xffb74d, up: 0xffb74d, icon: 105,
            m_bg: 0x24180f, m_fg: 0xfff3e0, m_hover: 0xbf360c, m_line: 0x553821, m_acc: 0xffb74d },
    Theme { key: "classic", label: "Классическая", bg: 0x161616, card: 0x212121, line: 0x2f2f2f, title: 0x9a9a9a,
            btn: 0x2a2a2a, sym: "", sym_col: 0xbdbdbd, up: 0xffb74d, icon: 106,
            m_bg: 0x202020, m_fg: 0xf2f2f2, m_hover: 0x3a3a3a, m_line: 0x333333, m_acc: 0x4fc3f7 },
    Theme { key: "light", label: "Светлая", bg: 0xf3f3f3, card: 0xffffff, line: 0xdcdcdc, title: 0x1565c0,
            btn: 0xe4e4e4, sym: "", sym_col: 0x1565c0, up: 0xe65100, icon: 106,
            m_bg: 0xfafafa, m_fg: 0x1b1b1b, m_hover: 0xd6e6f7, m_line: 0xe0e0e0, m_acc: 0x1565c0 },
];

static CUSTOM: std::sync::Mutex<Option<&'static Theme>> = std::sync::Mutex::new(None);
static LIGHT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn get(key: &str) -> &'static Theme {
    if key == "custom" {
        if let Some(t) = *CUSTOM.lock().unwrap() {
            return t;
        }
    }
    THEMES.iter().find(|t| t.key == key).unwrap_or(&THEMES[5])
}

fn rgb(c: u32) -> (f64, f64, f64) {
    (((c >> 16) & 0xff) as f64, ((c >> 8) & 0xff) as f64, (c & 0xff) as f64)
}

fn mix(a: u32, b: u32, t: f64) -> u32 {
    let (a, b) = (rgb(a), rgb(b));
    let f = |x: f64, y: f64| ((x + (y - x) * t).round().clamp(0.0, 255.0)) as u32;
    (f(a.0, b.0) << 16) | (f(a.1, b.1) << 8) | f(a.2, b.2)
}

/// Светлый цвет (по яркости)?
pub fn is_light(c: u32) -> bool {
    let (r, g, b) = rgb(c);
    0.2126 * r + 0.7152 * g + 0.0722 * b > 150.0
}

/// Своя тема из двух цветов: фон и акцент. Остальные цвета выводятся из них.
pub fn set_custom(bg: u32, acc: u32) {
    let light = is_light(bg);
    let toward = if light { 0x000000 } else { 0xffffff };
    let fg = if light { 0x1b1b1b } else { 0xf2f2f2 };
    let t = Theme {
        key: "custom", label: "Своя", bg, card: if light { mix(bg, 0xffffff, 0.7) } else { mix(bg, toward, 0.06) },
        line: mix(bg, toward, 0.14), title: acc, btn: mix(bg, toward, 0.10), sym: "", sym_col: acc, up: 0xffb74d,
        icon: 106, m_bg: mix(bg, toward, 0.03), m_fg: fg, m_hover: mix(bg, acc, 0.45), m_line: mix(bg, toward, 0.14),
        m_acc: acc,
    };
    *CUSTOM.lock().unwrap() = Some(Box::leak(Box::new(t)));
}

/// Включить подмену цветов текста под светлый фон окон.
pub fn set_light(on: bool) {
    LIGHT.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn light() -> bool {
    LIGHT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Цвет заливки (фон карточек, кнопок): белые и серые фоны светлой темы не трогаем —
/// подменяются только цвета-акценты (полосы, выделения), как у текста.
pub fn fix_fill(c: u32) -> u32 {
    match c {
        0xf2f2f2 | 0xffffff | 0xeeeeee | 0xe0e0e0 | 0xe3f2fd | 0x9a9a9a | 0x9e9e9e | 0xbdbdbd | 0x757575 => c,
        _ => fix(c),
    }
}

/// Цвет для рисования в окнах: на светлой теме светлый текст становится тёмным и т.п.
pub fn fix(c: u32) -> u32 {
    if !light() {
        return c;
    }
    match c {
        0xf2f2f2 | 0xffffff | 0xeeeeee | 0xe0e0e0 | 0xe3f2fd => 0x1b1b1b,
        0x9a9a9a | 0x9e9e9e | 0xbdbdbd | 0x757575 => 0x5f6368,
        0x4fc3f7 => 0x0277bd,
        0x81c784 | 0xa5d6a7 => 0x2e7d32,
        0xe57373 => 0xc62828,
        0xfff176 => 0xa67c00,
        0xffb74d | 0xff8a65 => 0xe65100,
        0x80cbc4 => 0x00897b,
        0x1b3a4a => 0xcfe8f7,
        0x2b3a2e => 0xc8e6c9,
        0x24452a => 0x9ccc9f,
        _ => c,
    }
}

/// Новогодняя — с 20 декабря по 14 января, иначе — время года.
pub fn by_date(d: Date) -> &'static str {
    if (d.m == 12 && d.d >= 20) || (d.m == 1 && d.d <= 14) {
        return "ny";
    }
    match d.m {
        12 | 1 | 2 => "winter",
        3..=5 => "spring",
        6..=8 => "summer",
        _ => "autumn",
    }
}
