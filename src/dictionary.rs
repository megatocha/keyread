//! Frequency dictionaries embedded into the binary.
//!
//! Files are produced by `scripts/prepare_dicts.py` from the
//! hermitdave/FrequencyWords corpus (OpenSubtitles 2018); each line is
//! `word count`, sorted by descending count. The format is directly
//! consumable by SymSpell (`term_index=0`, `count_index=1`, sep `" "`).

use crate::layouts::Lang;

pub const EN: &str = include_str!("../dictionaries/en.txt");
pub const RU: &str = include_str!("../dictionaries/ru.txt");
pub const UK: &str = include_str!("../dictionaries/uk.txt");
pub const DE: &str = include_str!("../dictionaries/de.txt");
pub const FR: &str = include_str!("../dictionaries/fr.txt");
pub const ES: &str = include_str!("../dictionaries/es.txt");
pub const IT: &str = include_str!("../dictionaries/it.txt");
pub const HE: &str = include_str!("../dictionaries/he.txt");

/// Embedded frequency dictionary text for a language.
pub fn text(lang: Lang) -> &'static str {
    match lang {
        Lang::En => EN,
        Lang::Ru => RU,
        Lang::Uk => UK,
        Lang::De => DE,
        Lang::Fr => FR,
        Lang::Es => ES,
        Lang::It => IT,
        Lang::He => HE,
    }
}
