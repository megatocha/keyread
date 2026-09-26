//! Word scoring: "how plausible is this word in language X".
//!
//! Primary signal is a SymSpell frequency dictionary (exact or edit-distance-1
//! lookup, Zipf log-probability). Words outside the dictionary fall back to a
//! character trigram model built from the same dictionary at startup, so rare
//! but plausible words (slang, infrequent forms) still receive a graded score
//! instead of a hard miss.

use std::collections::HashMap;
use std::hash::Hasher;

use symspell::{SymSpell, UnicodeStringStrategy, Verbosity};

use crate::detection::GLUE_CHARS;

/// Tunables of the scoring model. Values are in natural log units ("nats").
#[derive(Debug, Clone)]
pub struct ScorerConfig {
    /// Fuzzy (edit-distance <= 1) dictionary matches are only trusted for
    /// words at least this long — shorter words are too ambiguous.
    pub fuzzy_min_len: usize,
    /// Confidence subtracted from fuzzy (non-exact) dictionary matches.
    pub fuzzy_penalty: f64,
    /// Confidence subtracted from out-of-vocabulary (trigram-backed) words.
    pub oov_penalty: f64,
    /// Dictionary hits never score below this, regardless of frequency:
    /// being a real word at all is stronger evidence than a Zipf tail.
    pub min_dict_logp: f64,
    /// Out-of-vocabulary words never score below this. Keeps source-side
    /// junk (which often contains punctuation keys that are "unknown" to the
    /// trigram model) from being punished so hard that ANY relayout of it
    /// looks like an improvement.
    pub oov_floor: f64,
}

impl Default for ScorerConfig {
    fn default() -> Self {
        Self {
            fuzzy_min_len: 4,
            fuzzy_penalty: 0.7,
            oov_penalty: 3.5,
            min_dict_logp: -11.0,
            oov_floor: -12.0,
        }
    }
}

/// Result of scoring a single (lowercased) word.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WordScore {
    /// log P(word | language); higher is better.
    pub logp: f64,
    /// The word was found in the fuzzy dictionary (exact or edit-distance-1).
    pub dict_hit: bool,
    /// The word is a real word of this language: an exact entry in the full
    /// frequency list (much larger than the fuzzy dictionary). Categorical
    /// evidence, independent of frequency.
    pub real: bool,
    /// Length in chars of the word whose score this is.
    pub len: usize,
}

/// Fuzzy dictionary covers only the top of the frequency list; the real-word
/// set below spans the full embedded list.
const FUZZY_DICT_LINES: usize = 50_000;

pub struct LanguageScorer {
    speller: SymSpell<UnicodeStringStrategy>,
    total_count_ln: f64,
    /// Fingerprints (SipHash) of every real word of the language.
    real_words: std::collections::HashSet<u64>,
    trigrams: TrigramModel,
    cfg: ScorerConfig,
}

fn word_fingerprint(word: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    hasher.write(word.as_bytes());
    hasher.write_u8(0xFF);
    hasher.finish()
}

impl LanguageScorer {
    /// Build a scorer from an embedded `"word count"` dictionary.
    pub fn new(dict: &str, cfg: ScorerConfig) -> Self {
        let mut speller: SymSpell<UnicodeStringStrategy> =
            symspell::SymSpellBuilder::<UnicodeStringStrategy>::default()
                .max_dictionary_edit_distance(1)
                .prefix_length(7)
                .count_threshold(1)
                .build()
                .expect("valid SymSpell parameters");
        let mut total_count: f64 = 0.0;
        let mut real_words = std::collections::HashSet::new();
        for (line_no, line) in dict.lines().enumerate() {
            if line.is_empty() {
                continue;
            }
            // Fuzzy dictionary: only the frequency head of the list (memory).
            if line_no < FUZZY_DICT_LINES && speller.load_dictionary_line(line, 0, 1, " ") {
                if let Some((_w, count)) = line.rsplit_once(' ') {
                    total_count += count.parse::<f64>().unwrap_or(0.0);
                }
            }
            if let Some((word, _count)) = line.rsplit_once(' ') {
                real_words.insert(word_fingerprint(word));
            }
        }
        let trigrams = TrigramModel::build(dict);
        Self {
            speller,
            total_count_ln: total_count.max(1.0).ln(),
            real_words,
            trigrams,
            cfg,
        }
    }

    /// Score a lowercased, single-script alphabetic word with EXACT
    /// dictionary lookups only (used by the automatic detection). Punctuation
    /// keys that double as letters on other layouts (`;`, `,`, …) are
    /// accepted as word characters: they will have been converted by the
    /// time the word reaches the target language's scorer.
    pub fn word_score(&self, word: &str) -> Option<WordScore> {
        self.score_word(word, false)
    }

    /// Same, but fuzzy (edit-distance <= 1) dictionary matches are allowed.
    /// Used by the forced `/l` path, where the user explicitly asks for a
    /// best-effort guess.
    pub fn word_score_fuzzy(&self, word: &str) -> Option<WordScore> {
        self.score_word(word, true)
    }

    fn score_word(&self, word: &str, fuzzy: bool) -> Option<WordScore> {
        let len = word.chars().count();
        let ok = word
            .chars()
            .all(|c| c.is_alphabetic() || c == '\'' || GLUE_CHARS.contains(&c));
        if len == 0 || !ok {
            return None;
        }
        // A word containing characters outside this language's alphabet
        // (e.g. a Latin "ü" inside an otherwise Cyrillic word) must not get
        // dictionary credit: a fuzzy match "explaining" such a character is
        // spurious. It can only score via the floored trigram backoff.
        let real = self.real_words.contains(&word_fingerprint(word));
        if !self.trigrams.in_alphabet(word) {
            let logp =
                (self.trigrams.mean_logp(word) - self.cfg.oov_penalty).max(self.cfg.oov_floor);
            return Some(WordScore {
                logp,
                dict_hit: false,
                real,
                len,
            });
        }
        let max_ed = if fuzzy { 1 } else { 0 };
        if let Some((term, count)) = self.lookup(word, len, max_ed) {
            let mut logp = (count.max(1) as f64).ln() - self.total_count_ln;
            logp = logp.max(self.cfg.min_dict_logp);
            if term != word {
                logp -= self.cfg.fuzzy_penalty;
            }
            return Some(WordScore {
                logp,
                dict_hit: true,
                real,
                len,
            });
        }
        if real {
            // A real word beyond the fuzzy dictionary head: categorical
            // evidence at the dictionary floor, no frequency tail to speak of.
            return Some(WordScore {
                logp: self.cfg.min_dict_logp,
                dict_hit: false,
                real: true,
                len,
            });
        }
        let logp = (self.trigrams.mean_logp(word) - self.cfg.oov_penalty).max(self.cfg.oov_floor);
        Some(WordScore {
            logp,
            dict_hit: false,
            real,
            len,
        })
    }

    /// If `word` is a fuzzy (non-exact) dictionary hit, return the matched
    /// dictionary term — used to fix typos on top of the wrong layout in the
    /// forced `/l` path. Real words are never rewritten: a real word that
    /// looks like a typo is still a real word ("заебал" must not become
    /// "заехал").
    pub fn best_term(&self, word: &str) -> Option<String> {
        if !self.trigrams.in_alphabet(word) {
            return None;
        }
        if self.real_words.contains(&word_fingerprint(word)) {
            return None;
        }
        let len = word.chars().count();
        let (term, _count) = self.lookup(word, len, 1)?;
        if term == word {
            return None;
        }
        Some(term)
    }

    /// Look the word up in the dictionary.
    /// Returns `(matched_term, corpus_count)`.
    fn lookup(&self, word: &str, len: usize, max_ed: i64) -> Option<(String, i64)> {
        let suggestions = self.speller.lookup(word, Verbosity::Closest, max_ed);
        let best = suggestions
            .iter()
            .max_by_key(|s| (s.term == word, s.count))?;
        if best.term != word && len < self.cfg.fuzzy_min_len {
            return None; // fuzzy matches on very short words are noise
        }
        Some((best.term.clone(), best.count))
    }
}

/// Character trigram language model with boundary markers `^` / `$`.
///
/// Characters are mapped onto a per-language symbol table; probabilities use
/// a backoff chain trigram -> bigram -> unigram (a few hundred KB per
/// language), so unseen combinations degrade smoothly instead of receiving a
/// generous floor.
struct TrigramModel {
    symbol_idx: HashMap<char, u8>,
    /// Index of the `?` fallback symbol used for chars outside the table.
    unknown_idx: u8,
    /// Raw trigram counts, flattened `a*S^2 + b*S + c`.
    counts: Vec<u32>,
    /// Raw bigram counts, flattened `a*S + b`.
    bigrams: Vec<u32>,
    /// P(char).
    uni_p: Vec<f64>,
    total_tri: f64,
    total_bi: f64,
}

const BOUND_START: char = '^';
const BOUND_END: char = '$';
const UNKNOWN: char = '?';

/// Backoff weights: trigram, bigram, unigram.
const W_TRI: f64 = 0.85;
const W_BI: f64 = 0.13;
const W_UNI: f64 = 0.02;

impl TrigramModel {
    fn build(dict: &str) -> Self {
        let mut symbols: Vec<char> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for line in dict.lines() {
            if let Some(word) = line.split(' ').next() {
                for c in word.chars() {
                    if seen.insert(c) {
                        symbols.push(c);
                    }
                }
            }
        }
        symbols.sort();
        symbols.push(BOUND_START);
        symbols.push(BOUND_END);
        symbols.push(UNKNOWN);
        let symbol_idx: HashMap<char, u8> = symbols
            .iter()
            .copied()
            .enumerate()
            .map(|(i, c)| (c, i as u8))
            .collect();
        let unknown_idx = symbol_idx[&UNKNOWN];
        let s = symbols.len();
        let mut counts = vec![0u32; s * s * s];
        let mut bigrams = vec![0u32; s * s];
        let mut uni = vec![0u64; s];
        let mut total: u64 = 0;

        for line in dict.lines() {
            let Some((word, count)) = line.rsplit_once(' ') else {
                continue;
            };
            let count: u64 = count.parse().unwrap_or(0);
            if count == 0 {
                continue;
            }
            let idx_of = |c: char| *symbol_idx.get(&c).unwrap_or(&unknown_idx) as usize;
            let mut seq: Vec<usize> = Vec::with_capacity(word.chars().count() + 2);
            seq.push(idx_of(BOUND_START));
            seq.extend(word.chars().map(idx_of));
            seq.push(idx_of(BOUND_END));
            for w in seq.windows(3) {
                let flat = w[0] * s * s + w[1] * s + w[2];
                counts[flat] = counts[flat].saturating_add(count as u32);
                bigrams[w[0] * s + w[1]] = bigrams[w[0] * s + w[1]].saturating_add(count as u32);
                uni[w[2]] += count;
                total += count;
            }
        }

        let total_f = total.max(1) as f64;
        let uni_p: Vec<f64> = uni
            .iter()
            .map(|&c| (c as f64 + 1.0) / (total_f + s as f64))
            .collect();
        Self {
            symbol_idx,
            unknown_idx,
            counts,
            bigrams,
            uni_p,
            total_tri: total_f,
            total_bi: total_f,
        }
    }

    /// True when every character of `word` belongs to the language's
    /// alphabet (the symbol table is derived from the dictionary).
    fn in_alphabet(&self, word: &str) -> bool {
        word.chars().all(|c| self.symbol_idx.contains_key(&c))
    }

    /// Mean log-probability of the word under the trigram model.
    fn mean_logp(&self, word: &str) -> f64 {
        let idx_of = |c: char| *self.symbol_idx.get(&c).unwrap_or(&self.unknown_idx) as usize;
        let s = self.uni_p.len();
        let mut seq: Vec<usize> = Vec::with_capacity(word.chars().count() + 2);
        seq.push(idx_of(BOUND_START));
        seq.extend(word.chars().map(idx_of));
        seq.push(idx_of(BOUND_END));

        let mut sum = 0.0;
        let mut n = 0;
        for w in seq.windows(3) {
            let c3 = self.counts[w[0] * s * s + w[1] * s + w[2]] as f64;
            let c2 = self.bigrams[w[1] * s + w[2]] as f64;
            let p = (W_TRI * (c3 / self.total_tri)
                + W_BI * (c2 / self.total_bi)
                + W_UNI * self.uni_p[w[2]])
                .max(1e-9);
            sum += p.ln();
            n += 1;
        }
        if n == 0 {
            -20.0
        } else {
            sum / n as f64
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictionary;
    use crate::layouts::Lang;

    fn ru_scorer() -> LanguageScorer {
        LanguageScorer::new(dictionary::text(Lang::Ru), ScorerConfig::default())
    }

    fn en_scorer() -> LanguageScorer {
        LanguageScorer::new(dictionary::text(Lang::En), ScorerConfig::default())
    }

    #[test]
    fn dictionary_words_score_higher_than_gibberish() {
        let ru = ru_scorer();
        let real = ru.word_score("забыл").unwrap();
        let junk = ru.word_score("pfvtnbk").unwrap();
        assert!(real.dict_hit);
        assert!(!junk.dict_hit);
        assert!(real.logp > junk.logp);
    }

    #[test]
    fn frequent_word_beats_rare_word() {
        let en = en_scorer();
        let the = en.word_score("the").unwrap();
        let zebra = en.word_score("zebra").unwrap();
        assert!(the.logp > zebra.logp);
    }

    #[test]
    fn fuzzy_match_works_on_long_words() {
        let ru = ru_scorer();
        // Automatic scoring is exact-only: a typo is NOT a dictionary hit.
        let with_typo = ru.word_score("пртвет").unwrap();
        assert!(!with_typo.dict_hit, "auto scoring must be exact-only");
        // The forced /l path opts into fuzzy matching.
        let fuzzy = ru.word_score_fuzzy("пртвет").unwrap(); // привет, 1 edit
        assert!(fuzzy.dict_hit, "edit-distance-1 match expected");
        // Short words must not be fuzzily corrected; whatever the result is,
        // it must not crash.
        let _ = ru.word_score_fuzzy("пртве").unwrap();
    }

    #[test]
    fn short_word_requires_exact_match() {
        let en = en_scorer();
        // "a" is a real word: exact match must work even though it is short.
        let a = en.word_score("a").unwrap();
        assert!(a.dict_hit);
        // "b" is a single typo away from "a": must NOT match exactly,
        // and fuzzy on short words is disabled.
        let b = en.word_score("b").unwrap();
        assert!(!b.dict_hit || b.logp < a.logp);
    }

    #[test]
    fn cyrillic_words_rejected_by_english_scorer() {
        let en = en_scorer();
        let cyr = en.word_score("привет").unwrap();
        assert!(!cyr.dict_hit);
        assert!(cyr.logp < -10.0, "non-English word should score very low");
    }

    #[test]
    fn apostrophe_words() {
        let en = en_scorer();
        let _ = en.word_score("don't");
        let it = LanguageScorer::new(dictionary::text(Lang::It), ScorerConfig::default());
        let _ = it.word_score("l'italia");
    }

    #[test]
    fn hebrew_scorer() {
        let he = LanguageScorer::new(dictionary::text(Lang::He), ScorerConfig::default());
        let real = he.word_score("שלום").unwrap();
        let junk = he.word_score("akuo").unwrap();
        assert!(real.logp > junk.logp);
    }

    #[test]
    fn foreign_chars_get_no_dictionary_credit() {
        // "üай" mixes a Latin char into a Cyrillic word: no fuzzy match may
        // "explain" it (e.g. against "дай"/"май"). Pair-level typeability
        // checks handle the rest.
        let ru = ru_scorer();
        let mixed = ru.word_score("üай").unwrap();
        assert!(!mixed.dict_hit);
        assert!(mixed.logp < 0.0);
        // And no fuzzy term is offered for the reply either.
        assert_eq!(ru.best_term("üай"), None);
    }
}
