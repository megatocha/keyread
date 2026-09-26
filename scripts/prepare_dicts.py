#!/usr/bin/env python3
"""Download and prepare frequency dictionaries for keyread.

Source: hermitdave/FrequencyWords (OpenSubtitles 2018), file format: "word count".
The output files ("word count" per line, UTF-8, LF) are embedded into the bot
binary via include_str! and are also valid SymSpell unigram dictionaries.

Usage:
    python scripts/prepare_dicts.py [--top 200000] [--raw-dir dictionaries/raw]

Dictionaries are cleaned per language: a word is kept only if every character
belongs to the language's alphabet (internal apostrophes allowed where the
language uses them), then deduplicated (max count wins), sorted by frequency
and truncated to --top entries.
"""

from __future__ import annotations

import argparse
import sys
import unicodedata
from pathlib import Path
from urllib.request import urlretrieve

# Full (sorted by count desc) lists — much better coverage than the _50k cuts.
SOURCE = "https://raw.githubusercontent.com/hermitdave/FrequencyWords/master/content/2018/{lang}/{lang}_full.txt"

LANGS = ("en", "ru", "uk", "de", "fr", "es", "it", "he")

LATIN = set("abcdefghijklmnopqrstuvwxyz")
# Full Cyrillic block used by Russian (а-я plus ё).
CYRILLIC = set("абвгдежзийклмнопрстуфхцчшщъыьэюяё")

ALPHABETS: dict[str, set[str]] = {
    "en": LATIN,
    "ru": CYRILLIC,
    # Ukrainian: а-я without ё/ы/э/ъ, plus ґ є і ї.
    "uk": (CYRILLIC - {"ё", "ы", "э", "ъ"}) | {"є", "і", "ї", "ґ"},
    "de": LATIN | {"ä", "ö", "ü", "ß"},
    "fr": LATIN | {"à", "â", "æ", "ç", "é", "è", "ê", "ë", "î", "ï", "ô", "œ", "ù", "û", "ü", "ÿ"},
    "es": LATIN | {"á", "é", "í", "ó", "ú", "ü", "ñ"},
    "it": LATIN | {"à", "è", "é", "ì", "ò", "ù"},
    "he": set(chr(c) for c in range(0x05D0, 0x05EB)),
}

# Languages where an apostrophe may occur inside a word (elisions, glottal stops).
APOSTROPHE_LANGS = {"en", "fr", "it", "uk"}

# Words with fewer occurrences than this are subtitle noise (typos,
# nicknames): they would pollute exact matching.
MIN_COUNT = 3


def clean_word(lang: str, word: str) -> str | None:
    word = unicodedata.normalize("NFC", word.strip().lower())
    if not word:
        return None
    alphabet = ALPHABETS[lang]
    chars = list(word)
    for i, ch in enumerate(chars):
        if ch == "'" and lang in APOSTROPHE_LANGS and 0 < i < len(chars) - 1:
            continue  # internal apostrophe only, never leading/trailing
        if ch not in alphabet:
            return None
    return word


def prepare(lang: str, raw_dir: Path, out_dir: Path, top: int) -> int:
    raw_path = raw_dir / f"{lang}_full.txt"
    if not raw_path.exists():
        print(f"[{lang}] downloading {SOURCE.format(lang=lang)}")
        urlretrieve(SOURCE.format(lang=lang), raw_path)

    best: dict[str, int] = {}
    total_lines = 0
    for line_no, raw_line in enumerate(raw_path.read_text("utf-8").splitlines(), 1):
        line = raw_line.strip()
        if not line:
            continue
        parts = line.rsplit(" ", 1)
        if len(parts) != 2:
            print(f"[{lang}] skipping malformed line {line_no}: {raw_line!r}", file=sys.stderr)
            continue
        word, count = clean_word(lang, parts[0]), parts[1]
        if word is None or not count.isdigit():
            continue
        total_lines += 1
        c = int(count)
        if c > best.get(word, 0):
            best[word] = c

    # Keep only real words: the long tail of 1-2 occurrence tokens is mostly
    # subtitle noise (typos, nicknames) that would poison exact matching.
    best = {w: c for w, c in best.items() if c >= MIN_COUNT}

    ranked = sorted(best.items(), key=lambda kv: (-kv[1], kv[0]))[:top]
    out_path = out_dir / f"{lang}.txt"
    out_path.write_text("".join(f"{w} {c}\n" for w, c in ranked), encoding="utf-8", newline="\n")
    print(f"[{lang}] {total_lines} valid lines -> {len(ranked)} words -> {out_path}")
    return len(ranked)


def main() -> None:
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--top", type=int, default=200_000)
    parser.add_argument("--raw-dir", type=Path, default=root / "dictionaries" / "raw")
    args = parser.parse_args()
    args.raw_dir.mkdir(parents=True, exist_ok=True)
    out_dir = root / "dictionaries"
    out_dir.mkdir(exist_ok=True)

    for lang in LANGS:
        prepare(lang, args.raw_dir, out_dir, args.top)


if __name__ == "__main__":
    main()
