//! Supported languages and their keyboard layouts.
//!
//! Every layout is described relative to the US-QWERTY layout: a table of
//! `(us_char, layout_char)` pairs for the unshifted keys whose characters
//! differ from (or must be pinned to) the US ones. Keys not listed produce
//! the same character as on the US layout.
//!
//! A pair map `active -> intended` is then composed from the two tables:
//! input char produced by `active` for a physical key -> char produced by
//! `intended` for the same key. This yields the full N×N matrix of layout
//! pairs (including Latin↔Latin such as us↔de and Cyrillic↔Cyrillic ru↔uk)
//! from O(N) tables.

use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use thiserror::Error;

/// Languages supported out of the box. Each language corresponds to exactly
/// one physical keyboard layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Lang {
    En,
    Ru,
    Uk,
    De,
    Fr,
    Es,
    It,
    He,
}

pub const ALL_LANGS: [Lang; 8] = [
    Lang::En,
    Lang::Ru,
    Lang::Uk,
    Lang::De,
    Lang::Fr,
    Lang::Es,
    Lang::It,
    Lang::He,
];

impl Lang {
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Ru => "ru",
            Lang::Uk => "uk",
            Lang::De => "de",
            Lang::Fr => "fr",
            Lang::Es => "es",
            Lang::It => "it",
            Lang::He => "he",
        }
    }

    pub fn all_codes() -> &'static str {
        "en, ru, uk, de, fr, es, it, he"
    }

    /// Script the language's native alphabet belongs to.
    pub fn script(self) -> Script {
        match self {
            Lang::En | Lang::De | Lang::Fr | Lang::Es | Lang::It => Script::Latin,
            Lang::Ru | Lang::Uk => Script::Cyrillic,
            Lang::He => Script::Hebrew,
        }
    }

    /// Languages whose native script is `script`.
    pub fn langs_of_script(script: Script) -> impl Iterator<Item = Lang> {
        ALL_LANGS.into_iter().filter(move |l| l.script() == script)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Script {
    Latin,
    Cyrillic,
    Hebrew,
}

impl Script {
    /// Script of an alphabetic character. Non-alphabetic characters map to
    /// `None`.
    pub fn of_char(c: char) -> Option<Script> {
        if !c.is_alphabetic() {
            return None;
        }
        if matches!(c as u32, 0x0400..=0x04FF) {
            Some(Script::Cyrillic)
        } else if matches!(c as u32, 0x0590..=0x05FF) {
            Some(Script::Hebrew)
        } else {
            Some(Script::Latin)
        }
    }
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[error("unknown language code {0:?} (supported: en, ru, uk, de, fr, es, it, he)")]
pub struct UnknownLang(String);

impl FromStr for Lang {
    type Err = UnknownLang;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let lower = s.trim().to_lowercase();
        ALL_LANGS
            .into_iter()
            .find(|l| l.code() == lower)
            .ok_or_else(|| UnknownLang(s.trim().to_string()))
    }
}

impl fmt::Display for Lang {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The unshifted US-QWERTY keys we track: digits, lowercase letters and the
/// punctuation keys that other layouts remap.
const US_KEYS: &str = "0123456789abcdefghijklmnopqrstuvwxyz[];',./\\-=`";

/// `(us_char, layout_char)` for unshifted keys whose character differs from
/// the US layout. Absent keys are identical to the US layout.
// ru: ЙЦУКЕН
static RU: &[(char, char)] = &[
    ('q', 'й'),
    ('w', 'ц'),
    ('e', 'у'),
    ('r', 'к'),
    ('t', 'е'),
    ('y', 'н'),
    ('u', 'г'),
    ('i', 'ш'),
    ('o', 'щ'),
    ('p', 'з'),
    ('a', 'ф'),
    ('s', 'ы'),
    ('d', 'в'),
    ('f', 'а'),
    ('g', 'п'),
    ('h', 'р'),
    ('j', 'о'),
    ('k', 'л'),
    ('l', 'д'),
    ('z', 'я'),
    ('x', 'ч'),
    ('c', 'с'),
    ('v', 'м'),
    ('b', 'и'),
    ('n', 'т'),
    ('m', 'ь'),
    ('[', 'х'),
    (']', 'ъ'),
    (';', 'ж'),
    ('\'', 'э'),
    ('`', 'ё'),
    (',', 'б'),
    ('.', 'ю'),
    ('/', ','),
];

// uk: Ukrainian ЙЦУКЕН, same as ru except і/ї/є/ґ and no ё/ы/э/ъ.
static UK: &[(char, char)] = &[
    ('q', 'й'),
    ('w', 'ц'),
    ('e', 'у'),
    ('r', 'к'),
    ('t', 'е'),
    ('y', 'н'),
    ('u', 'г'),
    ('i', 'ш'),
    ('o', 'щ'),
    ('p', 'з'),
    ('a', 'ф'),
    ('s', 'і'),
    ('d', 'в'),
    ('f', 'а'),
    ('g', 'п'),
    ('h', 'р'),
    ('j', 'о'),
    ('k', 'л'),
    ('l', 'д'),
    ('z', 'я'),
    ('x', 'ч'),
    ('c', 'с'),
    ('v', 'м'),
    ('b', 'и'),
    ('n', 'т'),
    ('m', 'ь'),
    ('[', 'х'),
    (']', 'ї'),
    (';', 'ж'),
    ('\'', 'є'),
    ('\\', 'ґ'),
    ('`', '\''),
    (',', 'б'),
    ('.', 'ю'),
    ('/', ','),
];

// de: QWERTZ
static DE: &[(char, char)] = &[
    ('y', 'z'),
    ('z', 'y'),
    ('[', 'ü'),
    (']', '+'),
    (';', 'ö'),
    ('\'', 'ä'),
    ('-', 'ß'),
    ('/', '-'),
];

// fr: AZERTY. Note the digit row types symbols unshifted and digits with
// Shift (covered by FR_SHIFTED).
static FR: &[(char, char)] = &[
    ('a', 'q'),
    ('q', 'a'),
    ('z', 'w'),
    ('w', 'z'),
    (';', 'm'),
    ('m', ','),
    (',', ';'),
    ('.', ':'),
    ('/', '!'),
    ('\'', 'ù'),
    ('[', '^'),
    (']', '$'),
    ('\\', '*'),
    ('-', ')'),
    ('1', '&'),
    ('2', 'é'),
    ('3', '"'),
    ('4', '\''),
    ('5', '('),
    ('6', '-'),
    ('7', 'è'),
    ('8', '_'),
    ('9', 'ç'),
    ('0', 'à'),
];

// es: Spanish QWERTY. Letters match the US layout, accents are dead keys.
static ES: &[(char, char)] = &[(';', 'ñ'), ('-', '\''), ('/', '-'), ('=', '¡')];

// it: Italian QWERTY. Letters match the US layout.
static IT: &[(char, char)] = &[
    ('=', 'ì'),
    ('[', 'è'),
    (']', '+'),
    (';', 'ò'),
    ('\'', 'à'),
    ('\\', 'ù'),
    ('-', '\''),
    ('/', '-'),
];

static IT_SHIFTED: &[(char, char)] = &[
    ('@', '"'),
    ('#', '£'),
    ('^', '&'),
    ('&', '/'),
    ('*', '('),
    ('(', ')'),
    (')', '='),
];

// he: Israeli standard (SI 1452).
static HE: &[(char, char)] = &[
    ('q', '/'),
    ('w', '\''),
    ('e', 'ק'),
    ('r', 'ר'),
    ('t', 'א'),
    ('y', 'ט'),
    ('u', 'ו'),
    ('i', 'ן'),
    ('o', 'ם'),
    ('p', 'פ'),
    ('a', 'ש'),
    ('s', 'ד'),
    ('d', 'ג'),
    ('f', 'כ'),
    ('g', 'ע'),
    ('h', 'י'),
    ('j', 'ח'),
    ('k', 'ל'),
    ('l', 'ך'),
    (';', 'ף'),
    ('z', 'ז'),
    ('x', 'ס'),
    ('c', 'ב'),
    ('v', 'ה'),
    ('b', 'נ'),
    ('n', 'מ'),
    ('m', 'צ'),
    (',', 'ת'),
    ('.', 'ץ'),
    ('/', '.'),
];

/// The unshifted US digit row produces these when Shift is held.
const SHIFTED_US: &str = "!@#$%^&*()";

/// Shifted digit-row characters for layouts that differ from the US ones
/// (`?` sits on Shift+7 on ru/uk, `/` on Shift+7 on de, the classic "why
/// did my question mark become a slash" case).
static RU_SHIFTED: &[(char, char)] = &[('@', '"'), ('#', '№'), ('$', ';'), ('^', ':'), ('&', '?')];

static UK_SHIFTED: &[(char, char)] = &[('@', '"'), ('#', '№'), ('$', ';'), ('^', ':'), ('&', '?')];

static DE_SHIFTED: &[(char, char)] = &[('!', '"'), ('@', '§'), ('#', '$'), ('&', '/'), ('_', '?')];

static FR_SHIFTED: &[(char, char)] = &[
    ('!', '1'),
    ('@', '2'),
    ('#', '3'),
    ('$', '4'),
    ('%', '5'),
    ('^', '6'),
    ('&', '7'),
    ('*', '8'),
    ('(', '9'),
    (')', '0'),
];

/// A materialized keyboard layout.
#[derive(Debug, Clone)]
pub struct Layout {
    lang: Lang,
    /// physical key (us char) -> char produced by this layout (lowercase).
    from_us: HashMap<char, char>,
    /// US shifted char -> char produced by this layout with Shift held.
    from_us_shifted: HashMap<char, char>,
    /// every char this layout can produce.
    produces: std::collections::HashSet<char>,
}

impl Layout {
    pub fn new(lang: Lang) -> Self {
        let table: &[(char, char)] = match lang {
            Lang::En => &[],
            Lang::Ru => RU,
            Lang::Uk => UK,
            Lang::De => DE,
            Lang::Fr => FR,
            Lang::Es => ES,
            Lang::It => IT,
            Lang::He => HE,
        };
        let shifted_table: &[(char, char)] = match lang {
            Lang::Ru => RU_SHIFTED,
            Lang::Uk => UK_SHIFTED,
            Lang::De => DE_SHIFTED,
            Lang::Fr => FR_SHIFTED,
            Lang::It => IT_SHIFTED,
            _ => &[],
        };
        let mut from_us: HashMap<char, char> = table.iter().copied().collect();
        for us in US_KEYS.chars() {
            from_us.entry(us).or_insert(us);
        }
        let mut from_us_shifted: HashMap<char, char> = shifted_table.iter().copied().collect();
        for us in SHIFTED_US.chars() {
            from_us_shifted.entry(us).or_insert(us);
        }
        let mut produces: std::collections::HashSet<char> = from_us.values().copied().collect();
        produces.extend(from_us_shifted.values().copied());
        if lang == Lang::It {
            produces.insert('é');
        }
        Self {
            lang,
            from_us,
            from_us_shifted,
            produces,
        }
    }

    pub fn lang(&self) -> Lang {
        self.lang
    }

    /// Character this layout produces for a physical key (us char).
    pub fn char_for_key(&self, us: char) -> char {
        self.from_us.get(&us).copied().unwrap_or(us)
    }

    /// Character this layout produces for a physical key with Shift held.
    pub fn shifted_char_for_key(&self, us_shifted: char) -> char {
        self.from_us_shifted
            .get(&us_shifted)
            .copied()
            .unwrap_or(us_shifted)
    }
}

/// A directed pair of layouts: `active` was actually engaged while the user
/// meant to type on `intended`.
#[derive(Debug, Clone)]
pub struct PairMap {
    pub active: Lang,
    pub intended: Lang,
    /// lowercase input char (produced by `active`) -> lowercase char the
    /// `intended` layout would have produced for the same key.
    map: HashMap<char, char>,
    /// chars the active layout can type.
    active_produces: std::collections::HashSet<char>,
}

impl PairMap {
    pub fn new(active: &Layout, intended: &Layout) -> Self {
        let mut map = HashMap::new();
        for us in US_KEYS.chars() {
            let a = active.char_for_key(us);
            let i = intended.char_for_key(us);
            if a != i {
                map.insert(a, i);
            }
        }
        // Shifted digit-row layer ("?" vs "/" vs "&" on the same key…).
        for us in SHIFTED_US.chars() {
            let a = active.shifted_char_for_key(us);
            let i = intended.shifted_char_for_key(us);
            if a != i {
                map.insert(a, i);
            }
        }
        // Italian é is the only shifted letter that isn't the capital of the
        // unshifted one: Shift+[ types `{` in English, é in Italian.
        let shifted_bracket = |layout: &Layout| match layout.lang() {
            Lang::En => '{',
            Lang::It => 'é',
            _ => layout.char_for_key('['),
        };
        if active.lang() == Lang::It || (active.lang(), intended.lang()) == (Lang::En, Lang::It) {
            map.insert(shifted_bracket(active), shifted_bracket(intended));
        }
        Self {
            active: active.lang(),
            intended: intended.lang(),
            map,
            active_produces: active.produces.clone(),
        }
    }

    /// Whether the active layout can type `c` (lowercase input). A message
    /// containing a char the active layout cannot type cannot be fully
    /// explained by this pair.
    pub fn active_can_type(&self, c: char) -> bool {
        self.active_produces.contains(&c)
    }

    /// Lowercase conversion of a single char; `None` means "keep as is".
    pub fn map_char(&self, c: char) -> Option<char> {
        self.map.get(&c).copied()
    }

    /// Convert text, restoring the original per-character case pattern.
    /// Characters the pair does not remap (digits, unknown scripts,
    /// punctuation) are passed through unchanged.
    pub fn convert_text(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            let lower = c.to_lowercase().next().unwrap_or(c);
            match self.map_char(lower) {
                Some(mapped) if c.is_uppercase() => {
                    let upper: Vec<char> = mapped.to_uppercase().collect();
                    if upper.len() == 1 {
                        out.push(upper[0]);
                    } else {
                        out.push(mapped);
                    }
                }
                Some(mapped) => out.push(mapped),
                None => out.push(c),
            }
        }
        out
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// All directed pairs between the given layouts (excluding identities).
pub fn build_pair_maps(langs: &[Lang]) -> Vec<PairMap> {
    let layouts: Vec<Layout> = langs.iter().map(|&l| Layout::new(l)).collect();
    let mut pairs = Vec::with_capacity(layouts.len() * layouts.len());
    for active in &layouts {
        for intended in &layouts {
            if active.lang() == intended.lang() {
                continue;
            }
            pairs.push(PairMap::new(active, intended));
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(active: Lang, intended: Lang, text: &str) -> String {
        let pair = PairMap::new(&Layout::new(active), &Layout::new(intended));
        pair.convert_text(text)
    }

    #[test]
    fn italian_accented_vowels() {
        assert_eq!(
            conv(Lang::En, Lang::It, "citt' pi\\ cos= per; caff[ perch{"),
            "città più così però caffè perché"
        );
        assert_eq!(conv(Lang::It, Lang::En, "è é ì"), "[ { =");
        assert_eq!(conv(Lang::It, Lang::Ru, "è é"), "х х");
    }

    #[test]
    fn lang_codes_parse() {
        for l in ALL_LANGS {
            assert_eq!(l.code().parse::<Lang>().unwrap(), l);
            assert_eq!(l.code().to_uppercase().parse::<Lang>().unwrap(), l);
        }
        assert!("xx".parse::<Lang>().is_err());
    }

    #[test]
    fn us_to_ru() {
        assert_eq!(conv(Lang::En, Lang::Ru, "z pfvtnbk"), "я заметил");
        assert_eq!(conv(Lang::En, Lang::Ru, "z pf,sk"), "я забыл");
        assert_eq!(conv(Lang::En, Lang::Ru, "ghbdtn"), "привет");
        assert_eq!(conv(Lang::En, Lang::Ru, "Z PFVTNBK"), "Я ЗАМЕТИЛ");
        assert_eq!(conv(Lang::En, Lang::Ru, "Ghbdtn vbh"), "Привет мир");
    }

    #[test]
    fn ru_to_us() {
        assert_eq!(conv(Lang::Ru, Lang::En, "руддщ"), "hello");
        assert_eq!(conv(Lang::Ru, Lang::En, "цщкдв"), "world");
        assert_eq!(conv(Lang::Ru, Lang::En, "так"), "nfr");
    }

    #[test]
    fn digits_and_unknown_pass_through() {
        assert_eq!(conv(Lang::En, Lang::Ru, "2 xfvb 4"), "2 чами 4");
        assert_eq!(conv(Lang::En, Lang::Ru, "привет z"), "привет я");
    }

    #[test]
    fn us_to_uk_differs_from_ru() {
        assert_eq!(conv(Lang::En, Lang::Uk, "csy"), "сін");
        assert_eq!(conv(Lang::En, Lang::Ru, "csy"), "сын");
        assert_eq!(conv(Lang::En, Lang::Uk, "'km"), "єль");
        assert_eq!(conv(Lang::En, Lang::Ru, "'km"), "эль");
    }

    #[test]
    fn ru_to_uk_cyrillic_pair() {
        // ы -> і, э -> є, ъ -> ї
        assert_eq!(conv(Lang::Ru, Lang::Uk, "ы э ъ"), "і є ї");
    }

    #[test]
    fn us_to_de_qwertz() {
        assert_eq!(conv(Lang::En, Lang::De, "qwerty"), "qwertz");
        assert_eq!(conv(Lang::En, Lang::De, "yzlinder"), "zylinder");
        assert_eq!(conv(Lang::En, Lang::De, "gross-"), "grossß");
    }

    #[test]
    fn de_to_us() {
        assert_eq!(conv(Lang::De, Lang::En, "zylinder"), "yzlinder");
        assert_eq!(conv(Lang::De, Lang::En, "üöä"), "[;'");
    }

    #[test]
    fn us_to_fr_azerty() {
        assert_eq!(conv(Lang::En, Lang::Fr, "qwerty"), "azerty");
        assert_eq!(conv(Lang::En, Lang::Fr, "marché"), ",qrché");
    }

    #[test]
    fn he_layout() {
        assert_eq!(conv(Lang::En, Lang::He, "e"), "ק");
        assert_eq!(conv(Lang::En, Lang::He, "shalom"), "דישךםצ");
        assert_eq!(conv(Lang::He, Lang::En, "שלום"), "akuo");
    }

    #[test]
    fn shifted_digit_row() {
        // German Shift+7 is '/', Russian Shift+7 is '?': the question mark
        // typed on a German layout comes back through this layer. Note the
        // y/z swap: Russian 'н' lives on the y-key, German prints 'z' there.
        assert_eq!(conv(Lang::De, Lang::Ru, "lfez/"), "даун?");
        assert_eq!(conv(Lang::Ru, Lang::De, "даун?"), "lfez/");
        // French digit row is shifted on the layout itself.
        assert_eq!(conv(Lang::En, Lang::Fr, "123"), "&é\"");
    }

    #[test]
    fn script_detection() {
        assert_eq!(Script::of_char('a'), Some(Script::Latin));
        assert_eq!(Script::of_char('я'), Some(Script::Cyrillic));
        assert_eq!(Script::of_char('ї'), Some(Script::Cyrillic));
        assert_eq!(Script::of_char('ש'), Some(Script::Hebrew));
        assert_eq!(Script::of_char('2'), None);
    }
}
