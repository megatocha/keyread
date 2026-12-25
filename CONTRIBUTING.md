# Contributing

Small pull requests are welcome too. The most useful report is a false correction or a missed one: open an issue with the text as it was typed and what was meant.

## Checks

CI runs the same commands:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo machete   # unused dependencies
cargo audit     # known vulnerabilities, cargo-deny reads deny.toml
```

To try your changes, put the token of a test bot into `.env` and start it with `cargo run --release`.

## How detection works

1. **Filters.** Commands, links, mentions, e-mails, code and messages without enough letters are skipped.
2. **Hypotheses.** Latin, Cyrillic or Hebrew letters tell which layouts could have been active. For each pair "active → intended" the text is moved along the key tables. Every layout is described relative to US QWERTY, so the pairs build themselves, including ru↔uk and us↔de/fr. A punctuation key after a word may be its last letter in a Latin language (`citt'` is `città`): it counts as one when that makes a real word, and for `;` and `'` only when that word is about ten times more common.
3. **Scoring.** Each hypothesis gets

   Δ = Σ [ log P(fixed word | intended language) − log P(typed word | best language of its script) ]

   A word's probability comes from a frequency dictionary ([SymSpell](https://crates.io/crates/symspell), exact match or one typo). Words outside the dictionary fall back to a model of letter trigrams.
4. **Gates.** The correction is sent only when Δ is above `CONFIDENCE_THRESHOLD` and the result has enough dictionary words: two, or one of at least four letters. This protects names, abbreviations and short words. `/l` and private chats skip the gates.

When several layouts explain the same text, the more popular one goes first: en, de, fr, es, it, ru, uk, he.

The limits in `src/scorer.rs` were tuned on the examples in the tests of `src/detection.rs`. The test `score_diagnostics` prints the scores of single words:

```bash
cargo test score_diagnostics -- --nocapture
```

## Adding a language

1. Add it to `enum Lang` and describe its keys in `src/layouts.rs`, relative to US QWERTY.
2. Put the dictionary into `dictionaries/<code>.txt`: a word and its frequency per line, the most frequent first. `scripts/prepare_dicts.py` downloads and cleans [FrequencyWords](https://github.com/hermitdave/FrequencyWords).
3. Connect the file in `src/dictionary.rs`.
4. Translate the bot itself: copy `src/i18n/en.rs`, translate it and connect it in `src/i18n/mod.rs`. A missing text doesn't compile, and the tests check the placeholders, Telegram's length limits and that the engine really fixes both examples.
5. Add tests to `src/layouts.rs` and `src/detection.rs`.
