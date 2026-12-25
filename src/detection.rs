//! Wrong-layout detection engine.
//!
//! For an incoming message the engine enumerates hypotheses: "the user typed
//! with layout A engaged while meaning layout B". For every pair the message
//! is re-mapped onto layout B and scored as a two-sided likelihood-ratio test
//! (in log space, nats):
//!
//!     Δ = Σ_changed [ logP(converted word | intended) − logP(original word | any language of its script) ]
//!
//! The `changed` set contains only tokens the pair actually re-maps, which
//! uniformly handles whole-message slips and mixed texts such as
//! "я z pfvtnbk", words already typed in the right script cancel out on both
//! sides of Δ. A hypothesis wins only if Δ exceeds the confidence threshold
//! AND hard gates pass (enough dictionary hits), which protects against
//! names, abbreviations and single-letter noise.

use std::collections::HashMap;
use std::sync::Arc;

use tracing::instrument;

use crate::dictionary;
use crate::layouts::{ALL_LANGS, Lang, PairMap, Script, build_pair_maps};
use crate::scorer::{LanguageScorer, ScorerConfig, WordScore};

/// Tunables of the detection pipeline (nats = natural log units).
#[derive(Debug, Clone)]
pub struct DetectionConfig {
    /// Minimum Δ (score gain of the corrected text over the original) for a
    /// correction to fire.
    pub threshold_nats: f64,
    /// Messages shorter than this many chars are never analyzed.
    pub min_message_chars: usize,
    /// Messages longer than this many chars are never analyzed: layout slips
    /// are short chat messages, while long pasted texts are intentional.
    pub max_message_chars: usize,
    /// Minimum ratio of alphabetic chars among non-space characters.
    pub min_letter_ratio: f64,
    /// Minimum number of dictionary hits among converted words.
    pub min_dict_hits: usize,
    /// A single dictionary hit is only trusted for words at least this long
    /// (e.g. "руддщ" -> "hello").
    pub single_hit_min_len: usize,
}

impl Default for DetectionConfig {
    fn default() -> Self {
        Self {
            threshold_nats: 1.0,
            min_message_chars: 3,
            max_message_chars: 1000,
            min_letter_ratio: 0.5,
            min_dict_hits: 2,
            single_hit_min_len: 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Correction {
    /// Layout that was actually engaged while typing.
    pub active: Lang,
    /// Intended language of the corrected text.
    pub lang: Lang,
    pub text: String,
}

/// Per-message data shared by all pair hypotheses.
struct Prepared {
    tokens: Vec<Token>,
    /// Indices into `tokens` of the scoreable entries.
    scoreable_idx: Vec<usize>,
    /// Baseline score per scoreable token (best language of its own script).
    source: Vec<WordScore>,
}

/// Result of evaluating one layout pair over a message.
struct PairEval {
    delta: f64,
    dict_hits: usize,
    best_hit_len: usize,
    real_hits: usize,
    /// Unchanged words that are real in the target (Latin pairs only).
    real_kept: usize,
    /// Longest real converted word: micro-tokens ("d", "nn") must not
    /// satisfy the categorical criterion on their own.
    real_len: usize,
    all_real: bool,
}

impl Prepared {
    /// Whether the active layout of `pair` can type the entire message.
    /// Such hypotheses explain every word without assuming the user
    /// switched layouts mid-message.
    fn fully_typeable_by(&self, pair: &PairMap) -> bool {
        self.tokens.iter().all(|t| t.typeable_by(pair))
    }
}

/// Source-layout prior: when two hypotheses score similarly, the more
/// widespread source layout wins. Order reflects how common each keyboard is
/// as the "actually engaged" one (English first, then German, etc.).
const SOURCE_PRIOR: [Lang; 8] = [
    Lang::En,
    Lang::De,
    Lang::Fr,
    Lang::Es,
    Lang::It,
    Lang::Ru,
    Lang::Uk,
    Lang::He,
];

/// Penalty (nats) per priority rank applied to a pair's delta.
const PRIOR_STEP: f64 = 0.15;

/// Bonus (nats) per net real word gained by a relayout, used when ranking
/// competing hypotheses against each other ("даун ебаный" beats French
/// gibberish with a lucky fuzzy score).
const REAL_WORD_BONUS: f64 = 2.0;

/// How much more likely (nats, about 10 times) a word with a final accent must
/// be than the same word followed by `;` or `'`.
const ACCENT_MARGIN: f64 = 2.3;

fn source_prior(active: Lang) -> f64 {
    SOURCE_PRIOR.iter().position(|l| *l == active).unwrap_or(0) as f64 * PRIOR_STEP
}

/// Effective target languages for a chat: the per-chat selection, clipped to
/// the globally enabled set (a chat can never re-enable a language the
/// operator turned off via `ENABLED_LANGS`).
fn intersect_targets(targets: Option<&[Lang]>, default: &[Lang]) -> Vec<Lang> {
    match targets {
        None => default.to_vec(),
        Some(list) => {
            let mut out: Vec<Lang> = list
                .iter()
                .filter(|l| default.contains(l))
                .copied()
                .collect();
            out.sort();
            out.dedup();
            out
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    /// Char offset of the first token char in the message.
    start: usize,
    /// Char offset past the last token char.
    end: usize,
    /// Lowercased token text (letters and internal apostrophes only).
    lower: String,
    script: Script,
    /// Token contains digits or several scripts, excluded from scoring.
    neutral: bool,
    /// Key pressed right after the last letter. Not a part of the token, but
    /// may turn out to be its last letter ("citt'" is "città").
    tail: Option<char>,
}

impl Token {
    fn scoreable(&self) -> bool {
        !self.neutral
    }

    /// Whether the active layout of `pair` can physically type every letter
    /// of this token. Chars outside any layout model (digits, emoji,
    /// shifted punctuation) are exempt.
    fn typeable_by(&self, pair: &PairMap) -> bool {
        self.lower.chars().all(|c| {
            let layout_relevant = c.is_alphabetic() || GLUE_CHARS.contains(&c);
            !layout_relevant || pair.active_can_type(c)
        })
    }
}

/// Invisible formatting characters (zero-width spaces/joiners, directional
/// marks, BOM) that travel with text pasted from messengers and break
/// tokenization and layout mapping.
fn is_invisible(c: char) -> bool {
    matches!(c as u32, 0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0xFEFF)
}

fn strip_invisible(text: &str) -> std::borrow::Cow<'_, str> {
    if text.chars().any(is_invisible) {
        text.chars().filter(|c| !is_invisible(*c)).collect()
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

pub struct Engine {
    pairs: Vec<Arc<PairMap>>,
    scorers: HashMap<Lang, LanguageScorer>,
    /// Languages accepted as correction targets by default.
    default_targets: Vec<Lang>,
    cfg: DetectionConfig,
}

impl Engine {
    /// Build the engine for all languages. Heavy: loads and indexes all
    /// dictionaries (call once at startup). Per-language scorers are
    /// independent, so they build on scoped threads.
    pub fn new(cfg: DetectionConfig, default_targets: Vec<Lang>) -> Self {
        let scorer_cfg = ScorerConfig::default();
        let scorers: HashMap<Lang, LanguageScorer> = std::thread::scope(|s| {
            ALL_LANGS
                .iter()
                .map(|&lang| {
                    let cfg = scorer_cfg.clone();
                    s.spawn(move || (lang, LanguageScorer::new(dictionary::text(lang), cfg)))
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| h.join().expect("scorer thread panicked"))
                .collect()
        });
        let pairs = build_pair_maps(&ALL_LANGS)
            .into_iter()
            .filter(|p| !p.is_empty())
            .map(Arc::new)
            .collect();
        Self {
            pairs,
            scorers,
            default_targets,
            cfg,
        }
    }

    /// Analyze a message. `targets` restricts the intended languages
    /// (per-chat setting); `None` uses the instance default.
    #[instrument(skip(self, text), fields(len = text.len()))]
    pub fn analyze(&self, text: &str, targets: Option<&[Lang]>) -> Option<Correction> {
        let text = &*strip_invisible(text);
        if !self.prefilter(text) {
            return None;
        }
        // Automatic detection is exact-only: fuzzy matching stays exclusive
        // to the forced /l path (see analyze_forced).
        let fuzzy = false;
        let prepared = self.prepare(text, fuzzy)?;
        let allowed = intersect_targets(targets, &self.default_targets);
        let mut memo: HashMap<(usize, Lang, Lang), WordScore> = HashMap::new();

        // Hypotheses that can type the whole message take precedence: a
        // German-layout 'ü' must be explained by the de->* pairs, not waved
        // through by en->* pairs. Partial explanations (mixed texts with
        // mid-message layout switching) are only used when no full one fits.
        let src_real = prepared.source.iter().filter(|s| s.real).count();
        for full_explanation in [true, false] {
            let mut best: Option<(f64, &Arc<PairMap>)> = None;
            for pair in &self.pairs {
                if !allowed.contains(&pair.intended) {
                    continue;
                }
                if prepared.fully_typeable_by(pair) != full_explanation {
                    continue;
                }
                let Some(ev) = self.eval_pair(pair, &prepared, &mut memo, fuzzy) else {
                    continue;
                };
                // Two firing paths:
                // 1. confident likelihood gain with exact-dictionary support;
                // 2. categorical: the relayout turns EVERY word into a real
                //    word of the target language while the original was real
                //    nowhere: real-word evidence outweighs the continuous
                //    scores, so no threshold on Δ here. The real words must
                //    carry weight (longest >= 4): micro-tokens like "d", "nn"
                //    are real in every dictionary yet prove nothing
                //    ("в тт" must not become "d nn").
                //
                // Both require no net destruction of real words: a single
                // medium dictionary hit (e.g. a Ukrainian cognate inside
                // correct Russian text) must not outweigh a dozen words
                // the relayout turns into gibberish.
                let real_gain = (ev.real_hits + ev.real_kept) as i64 - src_real as i64;
                // Hits on two-letter words are weak evidence: they exist in
                // every dictionary ("го кс" turns into Hebrew "וח רב", and
                // "го" was already a real word). Without a longer real word,
                // the relayout must gain at least two real words.
                let strong_hit = ev.best_hit_len >= self.cfg.single_hit_min_len;
                let confident = ev.delta > self.cfg.threshold_nats
                    && (ev.dict_hits >= self.cfg.min_dict_hits || strong_hit)
                    && real_gain >= 0
                    && (strong_hit || real_gain >= 2);
                let categorical = ev.all_real && real_gain >= 1 && ev.real_len >= 4;
                if !confident && !categorical {
                    continue;
                }
                // Ranking: likelihood gain, minus the source-layout prior,
                // plus a bonus per net real word gained: real-word evidence
                // is what separates competing hypotheses ("даун ебаный" from
                // French gibberish).
                let effective =
                    ev.delta - source_prior(pair.active) + REAL_WORD_BONUS * real_gain as f64;
                if best.is_none_or(|(d, _)| effective > d) {
                    best = Some((effective, pair));
                }
            }
            if let Some((_delta, pair)) = best {
                let converted = self.build_output(pair, text, fuzzy);
                if converted == text {
                    return None;
                }
                tracing::debug!(
                    pair = %format!("{}->{}", pair.active, pair.intended),
                    full_explanation,
                    "layout slip detected"
                );
                return Some(Correction {
                    active: pair.active,
                    lang: pair.intended,
                    text: converted,
                });
            }
        }
        None
    }

    /// Forced analysis for the `/l` command: same hypothesis ranking as
    /// [`Engine::analyze`] but without the confidence threshold and the
    /// dictionary gates. Returns `None` when no pair remaps the text or when
    /// even the best hypothesis makes it *less* plausible (the text is
    /// already meaningful as typed).
    pub fn analyze_forced(&self, text: &str, targets: Option<&[Lang]>) -> Option<Correction> {
        let text = &*strip_invisible(text);
        let fuzzy = true;
        let prepared = self.prepare(text, fuzzy)?;
        let allowed = intersect_targets(targets, &self.default_targets);
        let mut memo: HashMap<(usize, Lang, Lang), WordScore> = HashMap::new();

        let src_real = prepared.source.iter().filter(|s| s.real).count();
        for full_explanation in [true, false] {
            let mut best: Option<(f64, &Arc<PairMap>)> = None;
            for pair in &self.pairs {
                if !allowed.contains(&pair.intended) {
                    continue;
                }
                if prepared.fully_typeable_by(pair) != full_explanation {
                    continue;
                }
                let Some(ev) = self.eval_pair(pair, &prepared, &mut memo, fuzzy) else {
                    continue;
                };
                let real_gain = (ev.real_hits + ev.real_kept) as i64 - src_real as i64;
                let effective =
                    ev.delta - source_prior(pair.active) + REAL_WORD_BONUS * real_gain as f64;
                if best.is_none_or(|(d, _)| effective > d) {
                    best = Some((effective, pair));
                }
            }
            // A non-positive best delta means the message is already at
            // least as plausible as any relayout of it.
            if let Some((delta, pair)) = best.filter(|(d, _)| *d > 0.0) {
                let converted = self.build_output(pair, text, fuzzy);
                if converted == text {
                    return None;
                }
                tracing::debug!(
                    pair = %format!("{}->{}", pair.active, pair.intended),
                    delta,
                    "forced relayout"
                );
                return Some(Correction {
                    active: pair.active,
                    lang: pair.intended,
                    text: converted,
                });
            }
        }
        None
    }

    /// Shared per-message preparation: tokenization and per-token baselines.
    fn prepare(&self, text: &str, fuzzy: bool) -> Option<Prepared> {
        let tokens: Vec<Token> = tokenize(text);
        let scoreable_idx: Vec<usize> = tokens
            .iter()
            .enumerate()
            .filter(|(_, t)| t.scoreable())
            .map(|(i, _)| i)
            .collect();
        if scoreable_idx.is_empty() {
            return None;
        }
        // Baseline: each token scored against the best language of its own
        // script ("the user actually meant a valid word they know").
        let source: Vec<WordScore> = scoreable_idx
            .iter()
            .map(|&i| self.best_source_score(&tokens[i], fuzzy))
            .collect();
        Some(Prepared {
            tokens,
            scoreable_idx,
            source,
        })
    }

    /// Evaluate one layout pair; `None` if the pair does not remap any
    /// scoreable token. `all_real` means every converted word is an exact
    /// real word of the target language.
    fn eval_pair(
        &self,
        pair: &PairMap,
        prepared: &Prepared,
        memo: &mut HashMap<(usize, Lang, Lang), WordScore>,
        fuzzy: bool,
    ) -> Option<PairEval> {
        let mut delta = 0.0f64;
        let mut dict_hits = 0usize;
        let mut best_hit_len = 0usize;
        let mut real_hits = 0usize;
        let mut real_kept = 0usize;
        let mut kept_len = 0usize;
        let mut real_len = 0usize;
        let mut converted_total = 0usize;
        let mut converted_real = 0usize;
        // Typeable words the relayout leaves unchanged still make up the
        // converted message, so they must be real in the target as well.
        let mut unchanged_all_real = true;
        let mut changed_any = false;

        for (i, &idx) in prepared.scoreable_idx.iter().enumerate() {
            let token = &prepared.tokens[idx];
            // Words containing chars this layout cannot type (e.g. 'ü' on a
            // US keyboard) are not explained by this hypothesis, so skip them;
            // full-coverage hypotheses are preferred at the decision stage.
            if !token.typeable_by(pair) {
                continue;
            }
            // NB: the cache key must include the active layout: different
            // active layouts produce different conversions for the same
            // intended language ("nt,y": en->ru gives "тебн", de->ru "тебя").
            let Some(converted) = self.intended_word(pair, token) else {
                // "скрины геймплея" -> ru->uk must not pass because only
                // "скрины" changed: "геймплея" stays and is not Ukrainian.
                let target = *memo
                    .entry((idx, pair.active, pair.intended))
                    .or_insert_with(|| self.score_target(pair.intended, &token.lower, fuzzy));
                unchanged_all_real &= target.real;
                // Latin layouts share most keys, so most words of a message
                // stay as they are. They count as evidence too: words of the
                // target language support it, foreign ones speak against it.
                if pair.active.script() == Script::Latin && pair.intended.script() == Script::Latin
                {
                    delta += target.logp - prepared.source[i].logp;
                    if target.real && prepared.source[i].real {
                        real_kept += 1;
                        kept_len = kept_len.max(target.len);
                    }
                }
                continue;
            };
            changed_any = true;
            let target = *memo
                .entry((idx, pair.active, pair.intended))
                .or_insert_with(|| self.score_target(pair.intended, &converted, fuzzy));
            delta += target.logp - prepared.source[i].logp;
            if target.dict_hit {
                dict_hits += 1;
                best_hit_len = best_hit_len.max(target.len);
            }
            converted_total += 1;
            if target.real {
                real_hits += 1;
                converted_real += 1;
                real_len = real_len.max(target.len);
            }
        }
        let all_real =
            converted_total > 0 && converted_real == converted_total && unchanged_all_real;
        // A short word is weak evidence on its own, but not among longer words
        // of the same language: "arrivo pi\\ tardi" is "arrivo più tardi".
        if all_real {
            best_hit_len = best_hit_len.max(kept_len);
        }
        changed_any.then_some(PairEval {
            delta,
            dict_hits,
            best_hit_len,
            real_hits,
            real_kept,
            real_len,
            all_real,
        })
    }

    /// The word a token stands for under `pair`; `None` if unchanged.
    ///
    /// Words of Latin languages may end with a key that is punctuation on
    /// another layout: Italian à è ì ò ù live there. Such a key is taken for
    /// a letter only when that makes a real word.
    fn intended_word(&self, pair: &PairMap, token: &Token) -> Option<String> {
        let body = Self::convert_token(pair, token);
        let Some(tail) = token.tail else {
            return body;
        };
        if pair.intended.script() != Script::Latin {
            return body;
        }
        let Some(letter) = pair.map_char(tail).filter(|c| c.is_alphabetic()) else {
            return body;
        };
        let mut word = body.clone().unwrap_or_else(|| token.lower.clone());
        word.push(letter);
        let accented = self.score_target(pair.intended, &word, false);
        // `;` and `'` also end ordinary words, so there the accented word has
        // to be much more common than the plain one: "sar'" is "sarà", but
        // "tirer;" is a French word and not the Italian "tirerò".
        let ordinary = matches!(tail, ';' | '\'')
            && Lang::langs_of_script(token.script).into_iter().any(|lang| {
                let plain = self.score_target(lang, &token.lower, false);
                plain.dict_hit && plain.logp > accented.logp - ACCENT_MARGIN
            });
        if accented.real && !ordinary {
            Some(word)
        } else {
            body
        }
    }

    /// Lowercase conversion of a token under `pair`; `None` if unchanged.
    fn convert_token(pair: &PairMap, token: &Token) -> Option<String> {
        let mut converted = String::with_capacity(token.lower.len());
        let mut changed = false;
        for c in token.lower.chars() {
            match pair.map_char(c) {
                Some(m) if m != c => {
                    converted.push(m);
                    changed = true;
                }
                _ => converted.push(c),
            }
        }
        changed.then_some(converted)
    }

    /// Assemble the corrected message: full layout remap of the text, plus
    /// in forced `/l` mode only, a spell pass that fixes typos made on
    /// top of the wrong layout (real words are never rewritten).
    fn build_output(&self, pair: &PairMap, text: &str, allow_substitution: bool) -> String {
        let converted = pair.convert_text(text);
        if !allow_substitution {
            return converted;
        }
        let scorer = &self.scorers[&pair.intended];
        let conv_chars: Vec<char> = converted.chars().collect();

        // Which characters the pair actually remapped (lowercase domain).
        let changed: Vec<bool> = text
            .chars()
            .map(|c| {
                let lower = c.to_lowercase().next().unwrap_or(c);
                pair.map_char(lower).is_some_and(|m| m != lower)
            })
            .collect();

        let mut out = String::with_capacity(converted.len());
        let mut pos = 0usize;
        for tok in tokenize(&converted) {
            out.extend(conv_chars[pos..tok.start].iter());
            let seg: String = conv_chars[tok.start..tok.end].iter().collect();
            let fully_remapped =
                (tok.start..tok.end).all(|i| changed.get(i).copied().unwrap_or(false));
            if fully_remapped
                && tok.scoreable()
                && let Some(term) = scorer.best_term(&seg.to_lowercase())
            {
                out.push_str(&restore_case(&seg, &term));
                pos = tok.end;
                continue;
            }
            out.push_str(&seg);
            pos = tok.end;
        }
        out.extend(conv_chars[pos..].iter());
        out
    }

    fn score_target(&self, lang: Lang, word: &str, fuzzy: bool) -> WordScore {
        let score = if fuzzy {
            self.scorers[&lang].word_score_fuzzy(word)
        } else {
            self.scorers[&lang].word_score(word)
        };
        score.unwrap_or(WordScore {
            logp: -30.0,
            dict_hit: false,
            real: false,
            len: word.chars().count(),
        })
    }

    /// Baseline score of an unchanged token: best over all languages of the
    /// token's script.
    fn best_source_score(&self, token: &Token, fuzzy: bool) -> WordScore {
        let mut best = WordScore {
            logp: -30.0,
            dict_hit: false,
            real: false,
            len: token.lower.chars().count(),
        };
        for lang in Lang::langs_of_script(token.script) {
            let score = if fuzzy {
                self.scorers[&lang].word_score_fuzzy(&token.lower)
            } else {
                self.scorers[&lang].word_score(&token.lower)
            };
            if let Some(score) = score
                && score.logp > best.logp
            {
                best = score;
            }
        }
        best
    }

    /// Cheap prefilter to drop messages that cannot be layout slips.
    fn prefilter(&self, text: &str) -> bool {
        let text = text.trim();
        if text.chars().count() > self.cfg.max_message_chars {
            return false; // long pastes are intentional content, not slips
        }
        if text.starts_with('/') {
            return false; // commands
        }
        // URLs, e-mails, mentions, code fragments: intentional text.
        if text.contains("://")
            || text.contains("www.")
            || text.contains("t.me")
            || text.contains('@')
            || text.contains('`')
        {
            return false;
        }
        let mut letters = 0usize;
        let mut non_space = 0usize;
        for c in text.chars() {
            if c.is_whitespace() {
                continue;
            }
            non_space += 1;
            if c.is_alphabetic() {
                letters += 1;
            }
        }
        non_space >= self.cfg.min_message_chars
            && letters as f64 / non_space as f64 >= self.cfg.min_letter_ratio
    }
}

/// Punctuation keys that are LETTERS on other layouts (`;`→ж, `'`→э,
/// `,`→б, `.`→ю, `/`→, …). Inside a word they belong to the token;
/// otherwise they are separators.
pub(crate) const GLUE_CHARS: &[char] = &['\'', ';', '[', ']', ',', '.', '/', '`'];

/// Split text into word tokens: maximal runs of alphabetic chars, with
/// punctuation keys that double as letters on other layouts allowed between
/// letters (e.g. "vj;tim" → "можешь"). Tokens spanning several scripts are
/// marked neutral. Spans are char offsets into `text`.
fn tokenize(text: &str) -> Vec<Token> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut start = None::<usize>;

    fn flush(
        current: &mut String,
        tokens: &mut Vec<Token>,
        start: &mut Option<usize>,
        end: usize,
        tail: Option<char>,
    ) {
        let Some(begin) = start.take() else {
            current.clear();
            return;
        };
        let word: String = current.trim_matches('\'').to_string();
        current.clear();
        if word.is_empty() {
            return;
        }
        let lower = word.to_lowercase();
        let mut script: Option<Script> = None;
        let mut neutral = false;
        for c in lower.chars() {
            if GLUE_CHARS.contains(&c) {
                continue;
            }
            match Script::of_char(c) {
                Some(s) => match script {
                    None => script = Some(s),
                    Some(prev) if prev != s => neutral = true,
                    _ => {}
                },
                None => neutral = true,
            }
        }
        if let Some(script) = script {
            tokens.push(Token {
                start: begin,
                end,
                lower,
                script,
                neutral,
                tail,
            });
        }
    }

    for (i, &c) in chars.iter().enumerate() {
        if c.is_alphabetic() {
            if start.is_none() {
                start = Some(i);
            }
            current.push(c);
            continue;
        }
        // A punctuation key stays inside the word when it sits between two
        // letters (letter–glue–letter); otherwise it separates words.
        if GLUE_CHARS.contains(&c)
            && !current.is_empty()
            && chars.get(i + 1).is_some_and(|n| n.is_alphabetic())
        {
            current.push(c);
            continue;
        }
        // "cos=0.5" is a formula: the last key of a word ends it.
        let ends_word = chars.get(i + 1).is_none_or(|n| !n.is_alphanumeric());
        let tail = (!c.is_whitespace() && ends_word).then_some(c);
        flush(&mut current, &mut tokens, &mut start, i, tail);
    }
    flush(&mut current, &mut tokens, &mut start, chars.len(), None);
    tokens
}

/// Restore the case pattern of `orig` onto the lowercased `replacement`.
fn restore_case(orig: &str, replacement: &str) -> String {
    let letters = orig
        .chars()
        .filter(|c| c.is_alphabetic())
        .collect::<Vec<_>>();
    let all_upper = !letters.is_empty() && letters.iter().all(|c| c.is_uppercase());
    let first_upper = letters.first().is_some_and(|c| c.is_uppercase());
    let mut chars = replacement.chars();
    let mut out = String::with_capacity(replacement.len() + 1);
    if all_upper {
        for c in chars {
            let up: Vec<char> = c.to_uppercase().collect();
            out.push(if up.len() == 1 { up[0] } else { c });
        }
    } else if first_upper {
        if let Some(c) = chars.next() {
            let up: Vec<char> = c.to_uppercase().collect();
            out.push(if up.len() == 1 { up[0] } else { c });
        }
        out.extend(chars);
    } else {
        out.push_str(replacement);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Building the engine loads all 8 dictionaries, so do it once.
    fn engine() -> &'static Engine {
        static ENGINE: std::sync::OnceLock<Engine> = std::sync::OnceLock::new();
        ENGINE.get_or_init(|| Engine::new(DetectionConfig::default(), ALL_LANGS.to_vec()))
    }

    fn detect(text: &str) -> Option<String> {
        engine().analyze(text, None).map(|c| c.text)
    }

    fn forced(text: &str) -> Option<String> {
        engine().analyze_forced(text, None).map(|c| c.text)
    }

    #[test]
    fn ukrainian_cognates_in_russian_text_are_not_corrected() {
        // Real-world false fire: correct Russian text where one word
        // ("карты") is also a real Ukrainian word ("карті") must not be
        // "translated", even though the single hit passes the length gate.
        assert_eq!(
            detect(
                "Всю клиентскую базу АТБ продали российским скамерам а $15.000.\n\n\
                 У кого есть банковские карты АТБ — выводите деньги и закрывай карту!! Срочно!!!"
            ),
            None
        );
    }

    #[test]
    fn intersect_targets_respects_defaults() {
        let defaults = [Lang::Ru, Lang::Uk];
        assert_eq!(intersect_targets(None, &defaults), vec![Lang::Ru, Lang::Uk]);
        // A chat selection can only narrow the global set down.
        assert_eq!(
            intersect_targets(Some(&[Lang::Ru, Lang::En]), &defaults),
            vec![Lang::Ru]
        );
        assert_eq!(intersect_targets(Some(&[]), &defaults), Vec::<Lang>::new());
    }

    // Positives.

    #[test]
    fn classic_ru_slip() {
        assert_eq!(detect("z pfvtnbk"), Some("я заметил".into()));
        assert_eq!(detect("ghbdtn"), Some("привет".into()));
        assert_eq!(detect("Ghbdtn vbh!"), Some("Привет мир!".into()));
        assert_eq!(
            detect("vj;tim rbyenm fylhtq?"),
            Some("можешь кинуть андрей?".into())
        );
    }

    #[test]
    fn en_slip_typed_on_ru_layout() {
        assert_eq!(detect("руддщ"), Some("hello".into()));
        assert_eq!(detect("руддщ цщкдв"), Some("hello world".into()));
    }

    #[test]
    fn german_active_slip_prefers_de_ru() {
        // Typed on a German (QWERTZ) keyboard intending "тебя": the y-key is
        // 'z' on QWERTZ. The de->ru hypothesis (exact "тебя") must beat
        // en->ru ("тебн", which fuzzily matches "тебе").
        assert_eq!(detect("nt,y"), Some("тебя".into()));
    }

    #[test]
    fn ru_to_en_with_vowel_ending() {
        // "руддо" converts to "hellj": one edit from "hello". Automatic
        // detection is exact-only (precision first), so it does not fire;
        // the forced /l path still resolves it.
        assert_eq!(detect("руддо"), None);
        assert_eq!(forced("руддо"), Some("hello".into()));
    }

    #[test]
    fn german_umlaut_slip() {
        // Typed on a German layout intending "хай йоу васап как дела": 'ü'
        // sits on the US '[' key, which is 'х' on ЙЦУКЕН. The passthrough
        // hypotheses (en/es/it -> ru) must lose: their "üай" contains a
        // non-Russian character and cannot get fuzzy dictionary credit.
        assert_eq!(
            detect("üfq qje dfcfg rfr ltkf"),
            Some("хай йоу васап как дела".into())
        );
    }

    #[test]
    fn rare_words_and_shifted_punctuation() {
        // Russian slang typed on a German layout: rare real words fire via
        // the categorical real-word criterion, and the German Shift+7 ('/')
        // maps back to the Russian '?'.
        assert_eq!(detect("lfey"), Some("даун".into()));
        assert_eq!(detect("negjq"), Some("тупой".into()));
        assert_eq!(detect("ehjl"), Some("урод".into()));
        assert_eq!(detect("ns xt lfez/"), Some("ты че даун?".into()));
    }

    #[test]
    fn mat_words_fire_and_stay_intact() {
        // Rare real words (mat) must fire via the categorical criterion.
        assert_eq!(detect("lfez t,fzsq"), Some("даун ебаный".into()));
        assert_eq!(detect(",ky pft,fk"), Some("блн заебал".into()));
        assert_eq!(detect("cerf"), Some("сука".into()));
        // Already-real mat is not "corrected" into anything.
        assert_eq!(detect("хуйло"), None);
        assert_eq!(detect("тварь"), None);
    }

    #[test]
    fn forced_mode_bypasses_gates() {
        let e = engine();
        let forced = |t: &str| e.analyze_forced(t, None).map(|c| c.text);
        assert_eq!(forced("nt,y"), Some("тебя".into()));
        assert_eq!(forced("руддо"), Some("hello".into()));
        // Already meaningful text: the best hypothesis makes it worse.
        assert_eq!(forced("привет"), None);
        assert_eq!(forced("hello"), None);
    }

    #[test]
    fn mixed_message_partial_fix() {
        // Only the Latin words are wrong; "я" stays and cancels on both sides.
        assert_eq!(detect("я z pfvtnbk"), Some("я я заметил".into()));
    }

    #[test]
    fn typo_on_top_of_wrong_layout() {
        // Typos on top of a wrong layout are intentionally not auto-fired
        // (fuzzy matching is reserved for the forced /l path, where the user
        // explicitly asks for a best-effort guess). "привет" typed with one
        // shifted key (р -> л) converts to "пливет":
        assert_eq!(detect("gkbdtn"), None);
        assert_eq!(forced("gkbdtn"), Some("привет".into()));
        // "hello" with one extra key press.
        assert_eq!(detect("рудщщ"), None);
        assert_eq!(forced("рудщщ"), Some("hello".into()));
        // Case is restored on the fixed word.
        assert_eq!(forced("Gkbdtn"), Some("Привет".into()));
    }

    #[test]
    fn uk_slip() {
        // "допомогу дякую" typed on the US layout ("ю" lives on the "." key).
        assert_eq!(detect("ljgjvjue lzre."), Some("допомогу дякую".into()));
    }

    #[test]
    fn case_is_preserved() {
        let out = detect("Z PFVTNBK").unwrap();
        assert_eq!(out, "Я ЗАМЕТИЛ");
        // The "," was produced by the "/" key on the ru layout, so the
        // mechanical conversion maps it back to "/".
        let out = detect("Руддщ, Zx!").unwrap();
        assert_eq!(out, "Hello/ Zx!");
    }

    #[test]
    fn punctuation_is_preserved() {
        // A Russian layout comma lives on the US "/" key.
        let out = detect("z pfvtnbk/ yj tckb kexibv").unwrap();
        assert_eq!(out, "я заметил, но если лучшим");
    }

    /// Prints calibration numbers; run with `--nocapture` when tuning
    /// thresholds.
    #[test]
    fn score_diagnostics() {
        let e = engine();
        for text in [
            "z pfvtnbk",
            "в тт",
            "ghbdtn",
            "руддщ",
            "руддщ цщкдв",
            "gkbdtn",
            "рудщщ",
            "ljgjvjue lzre.",
            "vj;tim rbyenm fylhtq?",
            "я z pfvtnbk",
            "hello world",
            "привет, как дела?",
            "bonjour tout le monde",
            "שלום מה קורה",
            "ruth",
        ] {
            println!("=== {text:?}");
            for token in tokenize(text) {
                let src = e.best_source_score(&token, false);
                println!(
                    "  token {:?} script={:?} src_lang_score={:.2} hit={}",
                    token.lower, token.script, src.logp, src.dict_hit
                );
                for lang in ALL_LANGS {
                    if let Some(score) = e.scorers[&lang].word_score(&token.lower) {
                        println!("    {lang}: {:.2} hit={}", score.logp, score.dict_hit);
                    }
                }
            }
        }
    }

    /// Prints the winning-pair computation for a positive case.
    #[test]
    fn debug_pair_delta() {
        let e = engine();
        for (active, intended, text) in [
            (Lang::En, Lang::Ru, "vj;tim rbyenm fylhtq?"),
            (Lang::En, Lang::Ru, "z pfvtnbk"),
            (Lang::Ru, Lang::En, "руддщ"),
        ] {
            let pair = e
                .pairs
                .iter()
                .find(|p| p.active == active && p.intended == intended)
                .unwrap();
            println!("=== {active}->{intended} {text:?}");
            for token in tokenize(text) {
                let Some(conv) = Engine::convert_token(pair, &token) else {
                    println!("  {:?} unchanged", token.lower);
                    continue;
                };
                let src = e.best_source_score(&token, false);
                let tgt = e.scorers[&intended].word_score(&conv);
                println!(
                    "  {:?} -> {conv:?} src={src:.2?} tgt={tgt:.2?}",
                    token.lower
                );
            }
        }
    }

    /// Reproduces user-reported cases end to end (ASCII-safe output).
    #[test]
    fn debug_user_cases() {
        let e = engine();
        for text in [
            "nt,y",
            "руддо",
            "üfq qje dfcfg rfr ltkf",
            "lfez t,fzsq",
            ",ky pft,fk",
            "cerf",
            "ns xt lfez/",
        ] {
            println!("########## {text:?}");
            let tokens = tokenize(text);
            let scoreable: Vec<&Token> = tokens.iter().filter(|t| t.scoreable()).collect();
            let source: Vec<WordScore> = scoreable
                .iter()
                .map(|t| e.best_source_score(t, false))
                .collect();
            let src_real = source.iter().filter(|s| s.real).count();
            let mut best: Option<(f64, Lang, Lang)> = None;
            for pair in &e.pairs {
                let mut delta = 0.0;
                let mut hits = 0usize;
                let mut hit_len = 0usize;
                let mut real_hits = 0usize;
                let mut real_len = 0usize;
                let mut changed = false;
                for (i, t) in scoreable.iter().enumerate() {
                    let Some(conv) = Engine::convert_token(pair, t) else {
                        continue;
                    };
                    changed = true;
                    let tgt = e.score_target(pair.intended, &conv, false);
                    delta += tgt.logp - source[i].logp;
                    if tgt.dict_hit {
                        hits += 1;
                        hit_len = hit_len.max(tgt.len);
                    }
                    if tgt.real {
                        real_hits += 1;
                        real_len = real_len.max(tgt.len);
                    }
                }
                if changed {
                    let gain = real_hits as i64 - src_real as i64;
                    let categorical = gain >= 1 && real_len >= 4;
                    let confident = delta > 1.0 && (hits >= 2 || hit_len >= 4);
                    println!(
                        "  pair {}->{} delta={delta:.3} hits={hits} hit_len={hit_len} real={real_hits} real_len={real_len} gain={gain} confident={confident} categorical={categorical}",
                        pair.active, pair.intended
                    );
                    if (confident || categorical) && best.is_none_or(|(d, _, _)| delta > d) {
                        best = Some((delta, pair.active, pair.intended));
                    }
                }
            }
            let correction = e.analyze(text, None);
            println!(
                "  FINAL winner_by_delta={best:?} analyze_active={:?} analyze_intended={:?} is_some={}",
                correction.as_ref().map(|c| c.active),
                correction.as_ref().map(|c| c.lang),
                correction.is_some(),
            );
        }
    }

    #[test]
    fn italian_accents_at_the_end_of_words() {
        for (typed, meant) in [
            ("citt'", "città"),
            ("la citt'", "la città"),
            ("perch{ no", "perché no"),
            ("non lo so perch{", "non lo so perché"),
            ("va bene cos=", "va bene così"),
            ("arrivo pi\\ tardi", "arrivo più tardi"),
            ("domani andr; al mare", "domani andrò al mare"),
            ("sar' pi\\ facile", "sarà più facile"),
        ] {
            assert_eq!(detect(typed).as_deref(), Some(meant), "{typed}");
        }
    }

    #[test]
    fn unchanged_words_support_a_latin_correction() {
        assert_eq!(
            detect("hasta ma;ana por la noche"),
            Some("hasta mañana por la noche".into())
        );
    }

    // Negatives.

    #[test]
    fn punctuation_after_real_words_is_not_an_accent() {
        for text in [
            "not far; go on",
            "il faut tirer; vite",
            "tirer;",
            "the old port; then we left",
            "he said 'met'",
            "the dogs' food",
            "l'ho vista, non e' vero",
            "perche' no",
            "y = cos=0.5",
            "das ist schon gut; danke",
            "c'est bon; merci",
            "hasta luego; nos vemos",
            "see arr[ and map{ here",
        ] {
            assert_eq!(detect(text), None, "{text}");
        }
    }

    #[test]
    fn real_sentences_are_not_corrected() {
        for lang in ALL_LANGS {
            let t = crate::i18n::texts(lang);
            for text in [
                t.intro_tail,
                t.about_tail,
                t.welcome,
                t.welcome_replace,
                t.enabled_here,
                t.l_no_text,
                t.layout_ok,
                t.replaced,
                t.cant_delete,
                t.save_failed,
                t.logs_unreadable,
                t.settings_lead,
                t.correction_private,
                t.correction_personal,
                t.replace_text,
                t.targets_text,
                t.flipped_none,
                t.exceptions_text,
                t.bot_lang_text,
                t.stats_empty,
            ] {
                let text = text.replace('’', "'");
                for part in text.split(['.', ':']).chain([text.as_str()]) {
                    assert_eq!(detect(part), None, "{lang}: {part}");
                }
            }
        }
    }

    /// Frequent words of the Latin languages followed by each key that may be
    /// an accented letter: which of them get corrected only because of it.
    #[test]
    #[ignore = "diagnostics, prints a report"]
    fn debug_tail_false_positives() {
        std::thread::scope(|scope| {
            for lang in [Lang::En, Lang::De, Lang::Fr, Lang::Es, Lang::It] {
                scope.spawn(move || {
                    let path = format!("dictionaries/{}.txt", lang.code());
                    let dict = std::fs::read_to_string(path).unwrap();
                    let words: Vec<&str> = dict
                        .lines()
                        .take(3000)
                        .filter_map(|l| l.split(' ').next())
                        .filter(|w| detect(w).is_none())
                        .collect();
                    for tail in [";", "'", "=", "[", "\\"] {
                        let fired: Vec<String> = words
                            .iter()
                            .filter_map(|w| detect(&format!("{w}{tail}")))
                            .collect();
                        println!(
                            "{lang} {tail} {} of {}: {fired:?}",
                            fired.len(),
                            words.len()
                        );
                    }
                });
            }
        });
    }

    #[test]
    fn normal_text_is_untouched() {
        assert_eq!(detect("привет, как дела?"), None);
        assert_eq!(detect("hello world, how are you"), None);
        assert_eq!(detect("Обычное русское сообщение без ошибок"), None);
        assert_eq!(detect("The quick brown fox jumps over the lazy dog"), None);
        assert_eq!(detect("Don't stop me now"), None);
    }

    #[test]
    fn other_latin_languages_are_not_corrected() {
        assert_eq!(detect("bonjour tout le monde"), None);
        assert_eq!(detect("esto es una prueba"), None);
        assert_eq!(detect("das ist ein test"), None);
    }

    #[test]
    fn ukrainian_text_is_not_corrected_to_ru() {
        assert_eq!(detect("привіт, як справи?"), None);
        assert_eq!(detect("дякую за допомогу"), None);
    }

    #[test]
    fn micro_text_of_tiny_real_words_is_untouched() {
        // "в тт" (TikTok): the relayout ("d nn") consists only of
        // micro-tokens that count as "real" everywhere, so that alone must
        // not satisfy the categorical criterion.
        assert_eq!(detect("в тт"), None);
        assert_eq!(detect("в тг"), None);
    }

    #[test]
    fn hebrew_text_is_untouched() {
        assert_eq!(detect("שלום מה קורה"), None);
    }

    #[test]
    fn noise_is_filtered() {
        assert_eq!(detect("ok"), None);
        assert_eq!(detect("lol"), None);
        assert_eq!(detect("2 + 2 = 4"), None);
        assert_eq!(detect("https://example.com/a?b=1"), None);
        assert_eq!(detect("@user привет"), None);
        assert_eq!(detect("#tag ничего"), None);
        assert_eq!(detect("/start"), None);
        assert_eq!(detect("..."), None);
        assert_eq!(detect("ab"), None);
    }

    #[test]
    fn invisible_unicode_is_stripped() {
        // Zero-width characters from pasted text must not break detection.
        assert_eq!(detect("руд\u{200B}дщ"), Some("hello".into()));
        assert_eq!(
            detect("\u{200E}ns xt lfez/\u{200F}"),
            Some("ты че даун?".into())
        );
    }

    #[test]
    fn overly_long_messages_are_skipped() {
        // A wall of text is intentional content, not a layout slip, even if
        // its beginning looks like one.
        let long = "руддщ ".repeat(300);
        assert_eq!(detect(long.trim()), None);
        assert_eq!(detect("руддщ"), Some("hello".into()));
    }

    #[test]
    fn short_english_words_are_not_corrected() {
        // "ok" would map to "щл" and back; short words must not fire.
        assert_eq!(detect("he"), None);
        assert_eq!(detect("on"), None);
    }

    #[test]
    fn two_letter_hits_are_not_evidence() {
        // Real Russian chat text whose letters also spell two-letter Hebrew
        // words ("го кс" -> "וח רב", "Аш аш аш" -> "כן כן כן").
        assert_eq!(detect("го кс"), None);
        assert_eq!(detect("Аш аш аш"), None);
    }

    #[test]
    fn relayout_must_make_every_word_real() {
        // "скрины" would become Ukrainian "скрині" (ы -> і), but the rest of
        // the Russian sentence is not Ukrainian, so nothing is converted.
        assert_eq!(detect("скрины геймплея"), None);
    }

    // Tokenizer.

    #[test]
    fn tokenizer_basics() {
        let t = tokenize("Hello, don't w0rld-שלום!");
        let texts: Vec<&str> = t.iter().map(|x| x.lower.as_str()).collect();
        // '-' is not a letter key on any layout, so it always separates;
        // digits act as separators too.
        assert_eq!(texts, vec!["hello", "don't", "w", "rld", "שלום"]);
        assert_eq!(t[0].script, Script::Latin);
        assert_eq!(t[4].script, Script::Hebrew);
        // Spans point back into the original text.
        let src: Vec<char> = "Hello, don't w0rld-שלום!".chars().collect();
        for token in &t {
            let seg: String = src[token.start..token.end].iter().collect();
            assert_eq!(seg.to_lowercase(), token.lower);
        }
    }

    #[test]
    fn tokenizer_glues_punctuation_keys() {
        // ';' is a letter on the ru/uk layouts (ж): "vj;tim" = "можешь".
        let t = tokenize("vj;tim cj,f.rf");
        let texts: Vec<&str> = t.iter().map(|x| x.lower.as_str()).collect();
        assert_eq!(texts, vec!["vj;tim", "cj,f.rf"]);
        assert!(t.iter().all(|x| x.script == Script::Latin));
        // Trailing punctuation still separates.
        assert_eq!(
            tokenize("hello, world")
                .iter()
                .map(|x| x.lower.as_str())
                .collect::<Vec<_>>(),
            vec!["hello", "world"]
        );
    }

    #[test]
    fn tokenizer_apostrophe_edges() {
        let t = tokenize("'ello'");
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].lower, "ello");
    }
}
