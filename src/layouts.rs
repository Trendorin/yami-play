// Раскладки для сочетаний клавиш (как в yami-files, src/keys.rs). Сочетания ловятся по букве
// включённой латинской раскладки (Ctrl+A на AZERTY — там, где на ней A), а в нелатинской — по
// первой латинской из списка, без неё — по месту клавиши на us: ctrl+c работает и в русской раскладке.

use xkbcommon::xkb;

/// знаки клавиш по evdev-кодам (буквы, цифры и знаки — все ниже 64), 0 — без знака
type Table = [u8; 64];

/// us по местам клавиш: когда латинской раскладки нет совсем
const US: Table = {
    let mut t = [0u8; 64];
    let rows: [(usize, &[u8]); 4] = [(2, b"1234567890-="), (16, b"qwertyuiop[]"), (30, b"asdfghjkl;'`"), (43, b"\\zxcvbnm,./")];
    let mut r = 0;
    while r < rows.len() {
        let (at, keys) = rows[r];
        let mut i = 0;
        while i < keys.len() {
            t[at + i] = keys[i];
            i += 1;
        }
        r += 1;
    }
    t
};

/// раскладки для сочетаний: знаки клавиш каждой (None — нелатинская) и включённая. Карту xkb не
/// держим: таблицы по 64 байта берутся из неё, когда композитор её присылает
#[derive(Default)]
pub struct Layouts {
    groups: Vec<Option<Table>>,
    pub active: usize,
}

impl Layouts {
    pub fn from_keymap(km: &xkb::Keymap) -> Self {
        Layouts { groups: (0..km.num_layouts()).map(|g| latin_table(km, g)).collect(), active: 0 }
    }

    /// карта текстом, как её присылает wl_keyboard; не разобралась — как на us
    pub fn from_string(s: String) -> Self {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        xkb::Keymap::new_from_string(&ctx, s, xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS).map(|km| Self::from_keymap(&km)).unwrap_or_default()
    }

    /// знак клавиши (evdev-код) для сочетания: из включённой раскладки, если она латинская (AZERTY,
    /// QWERTZ, Dvorak); в нелатинской — из первой латинской в списке, без неё — по месту на us
    pub fn chord(&self, raw: u32) -> Option<char> {
        let t = self.groups.get(self.active).copied().flatten().or_else(|| self.groups.iter().flatten().next().copied()).unwrap_or(US);
        t.get(raw as usize).filter(|&&b| b != 0).map(|&b| b as char)
    }
}

/// знаки клавиш одной раскладки без Shift; None — раскладка нелатинская (латиницей меньше половины
/// букв). В ряду цифр знак без Shift уступает цифре с Shift (AZERTY: & → 1), кроме - и =
fn latin_table(km: &xkb::Keymap, g: u32) -> Option<Table> {
    let sym = |raw: usize, level: u32| km.key_get_syms_by_level(xkb::Keycode::new(raw as u32 + 8), g, level).first().and_then(|s| s.key_char()).filter(|c| c.is_ascii_graphic()).map(|c| c.to_ascii_lowercase() as u8);
    let mut t = [0u8; 64];
    for (raw, b) in t.iter_mut().enumerate() {
        *b = sym(raw, 0).unwrap_or(0);
        if (2..=13).contains(&raw) && !b.is_ascii_alphanumeric() && *b != b'-' && *b != b'=' {
            if let Some(d) = sym(raw, 1).filter(|d| d.is_ascii_digit()) {
                *b = d;
            }
        }
    }
    (t.iter().filter(|b| b.is_ascii_lowercase()).count() >= 13).then_some(t)
}

#[cfg(test)]
mod t {
    use super::*;

    /// раскладки по именам xkb, как их собирает композитор; `active` — включённая
    fn kb(layout: &str, active: usize) -> Layouts {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let km = xkb::Keymap::new_from_names(&ctx, "evdev", "pc105", layout, "", None, xkb::KEYMAP_COMPILE_NO_FLAGS).expect(layout);
        Layouts { active, ..Layouts::from_keymap(&km) }
    }

    // evdev-коды мест клавиш на us
    const Q: u32 = 16;
    const W: u32 = 17;
    const A: u32 = 30;
    const Z: u32 = 44;
    const C: u32 = 46;
    const M: u32 = 50;
    const COMMA: u32 = 51;
    const ONE: u32 = 2;
    const SIX: u32 = 7;
    const MINUS: u32 = 12;
    const EQ: u32 = 13;

    #[test]
    fn qwerty() {
        let k = kb("us", 0);
        assert_eq!([Q, W, A, Z, C, COMMA, ONE, MINUS, EQ].map(|r| k.chord(r)), [Some('q'), Some('w'), Some('a'), Some('z'), Some('c'), Some(','), Some('1'), Some('-'), Some('=')]);
    }

    #[test]
    fn azerty() {
        // буквы — где они на AZERTY; цифры — ряд &é"…, минус — на месте 6, запятая — на месте M
        let k = kb("fr", 0);
        assert_eq!([Q, W, A, Z, C, M, COMMA].map(|r| k.chord(r)), [Some('a'), Some('z'), Some('q'), Some('w'), Some('c'), Some(','), Some(';')]);
        assert_eq!([ONE, ONE + 1, SIX, MINUS, EQ].map(|r| k.chord(r)), [Some('1'), Some('2'), Some('-'), Some(')'), Some('=')]);
    }

    #[test]
    fn qwertz_dvorak() {
        assert_eq!(kb("de", 0).chord(21), Some('z'));
        assert_eq!(kb("de", 0).chord(Z), Some('y'));
        // Dvorak: на месте C — j, на месте L — n
        let k = kb("us(dvorak)", 0);
        assert_eq!([C, 38, A].map(|r| k.chord(r)), [Some('j'), Some('n'), Some('a')]);
    }

    #[test]
    fn russian() {
        // в русской — по первой латинской: ru,us и us,ru дают одно, fr,ru — места AZERTY
        for (layout, ru) in [("ru,us", 0), ("us,ru", 1)] {
            let k = kb(layout, ru);
            assert_eq!([C, Z, COMMA, ONE].map(|r| k.chord(r)), [Some('c'), Some('z'), Some(','), Some('1')], "{layout}");
        }
        let k = kb("fr,ru", 1);
        assert_eq!([Q, C, ONE].map(|r| k.chord(r)), [Some('a'), Some('c'), Some('1')]);
        assert_eq!(kb("fr,ru", 0).chord(Q), Some('a'));
        // ни одной латинской — места клавиш на us, как было
        let k = kb("ru", 0);
        assert_eq!([Q, C, COMMA].map(|r| k.chord(r)), [Some('q'), Some('c'), Some(',')]);
        assert_eq!(kb("gr", 0).chord(A), Some('a'));
    }

    #[test]
    fn from_text() {
        // карта текстом, как от композитора: та же, что из имён
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let km = xkb::Keymap::new_from_names(&ctx, "evdev", "pc105", "fr,ru", "", None, xkb::KEYMAP_COMPILE_NO_FLAGS).unwrap();
        let k = Layouts { active: 1, ..Layouts::from_string(km.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1)) };
        assert_eq!([Q, C].map(|r| k.chord(r)), [Some('a'), Some('c')]);
        assert_eq!(Layouts::from_string("nonsense".into()).chord(Q), Some('q'));
    }

    #[test]
    fn no_keymap() {
        let k = Layouts::default();
        assert_eq!([Q, A, 43, 53, 1, 63].map(|r| k.chord(r)), [Some('q'), Some('a'), Some('\\'), Some('/'), None, None]);
        assert_eq!(k.chord(1000), None);
    }
}
