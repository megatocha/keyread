//! Interface languages: one struct with every user-facing string and one
//! file per language, so a missing translation doesn't compile.

mod de;
mod en;
mod es;
mod fr;
mod he;
mod it;
pub(crate) mod ru;
mod uk;

use frankenstein::types::User;

use crate::layouts::Lang;
use crate::state::AppState;

/// `{}` marks where a value goes, see [`fill`]. Fields named `*_html` are
/// sent as HTML, the rest as plain text.
pub struct Texts {
    pub lang: Lang,

    // Greeting and bot profile.
    /// Real slips of this language's users: what was typed, what was meant.
    /// The engine must fix each of them (checked by a test).
    pub examples: [(&'static str, &'static str); 2],
    pub question: &'static str,
    pub intro_tail: &'static str,
    pub about_tail: &'static str,
    /// Followed by the first example.
    pub short: &'static str,
    pub add_to_group: &'static str,
    pub help_html: &'static str,
    pub welcome: &'static str,
    pub welcome_replace: &'static str,

    // Command menu.
    pub cmd_l: &'static str,
    pub cmd_settings: &'static str,
    pub cmd_on: &'static str,
    pub cmd_off: &'static str,
    pub cmd_help: &'static str,

    // Answers.
    pub enabled_here: &'static str,
    pub disabled_here: &'static str,
    pub l_usage: &'static str,
    pub l_no_text: &'static str,
    pub layout_ok: &'static str,
    pub replaced: &'static str,
    pub cant_delete: &'static str,
    pub mute: &'static str,
    pub muted: &'static str,
    pub admins_only: &'static str,
    pub save_failed: &'static str,
    pub unknown_action: &'static str,

    // Owner-only log viewer.
    pub no_access: &'static str,
    pub logs_off: &'static str,
    pub logs_missing: &'static str,
    pub logs_no_day: &'static str,
    pub logs_unreadable: &'static str,
    pub logs_empty: &'static str,
    pub refresh_failed: &'static str,

    // Settings menu.
    /// Plain word that opens the menu, lowercase.
    pub settings_word: &'static str,
    pub settings: &'static str,
    pub settings_lead: &'static str,
    pub correction_btn: &'static str,
    pub targets_btn: &'static str,
    pub replace_btn: &'static str,
    pub bot_lang_btn: &'static str,
    pub on: &'static str,
    pub off: &'static str,
    pub turn_on: &'static str,
    pub turn_off: &'static str,
    pub back: &'static str,
    pub all: &'static str,
    pub nothing: &'static str,
    pub none: &'static str,

    pub correction_title: &'static str,
    /// Two values: the typed text and the meant one.
    pub correction_text: &'static str,
    pub correction_group_html: &'static str,
    pub correction_private: &'static str,
    pub correction_personal: &'static str,

    pub replace_title: &'static str,
    pub replace_text: &'static str,
    pub replace_rights_html: &'static str,

    pub targets_title: &'static str,
    pub targets_text: &'static str,
    pub target_removed: &'static str,
    pub target_added: &'static str,
    pub target_added_all: &'static str,
    pub flip: &'static str,
    pub flipped_all: &'static str,
    pub flipped_none: &'static str,
    pub flipped: &'static str,

    pub exceptions_btn: &'static str,
    pub exceptions_title: &'static str,
    pub exceptions_text: &'static str,
    pub exception_added: &'static str,
    pub exception_removed: &'static str,

    pub bot_lang_title: &'static str,
    pub bot_lang_text: &'static str,
    pub bot_lang_auto: &'static str,

    pub stats: &'static str,
    pub stats_total: &'static str,
    pub stats_last: &'static str,
    pub stats_empty: &'static str,
    pub stats_pairs: &'static str,
    pub stats_top: &'static str,
    pub just_now: &'static str,
    /// Seconds, minutes, hours, days, months, years. Abbreviated, so no
    /// plural forms are needed.
    pub ago: [&'static str; 6],
}

/// Texts of one interface language.
pub fn texts(lang: Lang) -> &'static Texts {
    match lang {
        Lang::En => &en::TEXTS,
        Lang::Ru => &ru::TEXTS,
        Lang::Uk => &uk::TEXTS,
        Lang::De => &de::TEXTS,
        Lang::Fr => &fr::TEXTS,
        Lang::Es => &es::TEXTS,
        Lang::It => &it::TEXTS,
        Lang::He => &he::TEXTS,
    }
}

/// Interface language for a Telegram `language_code` (`de`, `pt-br`, ...).
/// Anything we don't speak gets English.
pub fn detect(language_code: Option<&str>) -> Lang {
    let code = language_code.unwrap_or_default();
    let primary = code.split(['-', '_']).next().unwrap_or_default();
    match primary.to_ascii_lowercase().as_str() {
        // The pre-1989 code of Hebrew, still sent by some Android phones.
        "iw" => Lang::He,
        primary => primary.parse().unwrap_or(Lang::En),
    }
}

/// Texts for one user: the language picked in the settings, otherwise the
/// language of their Telegram app.
pub async fn for_user(state: &AppState, user: Option<&User>) -> &'static Texts {
    let Some(user) = user else {
        return texts(Lang::En);
    };
    let picked = match state.storage.user_settings(user.id).await {
        Ok(settings) => settings.bot_lang,
        Err(e) => {
            tracing::warn!(error = %e, "user_settings failed; using the app language");
            None
        }
    };
    texts(picked.unwrap_or_else(|| detect(user.language_code.as_deref())))
}

/// Put `value` in place of the first `{}`.
pub fn fill(template: &str, value: impl std::fmt::Display) -> String {
    template.replacen("{}", &value.to_string(), 1)
}

impl Texts {
    fn examples_with(&self, line: impl Fn(&str, &str) -> String) -> String {
        self.examples
            .map(|(typed, meant)| line(typed, meant))
            .join("\n")
    }

    /// `/start` in a private chat. The examples hold no HTML characters.
    pub fn intro_html(&self) -> String {
        format!(
            "<b>{}</b>\n\n{}\n\n{}",
            self.question,
            self.examples_with(|typed, meant| format!("<code>{typed}</code> → {meant}")),
            self.intro_tail
        )
    }

    /// Bot description, shown in an empty chat (up to 512 characters).
    pub fn about(&self) -> String {
        format!(
            "{}\n\n{}\n\n{}",
            self.question,
            self.examples_with(|typed, meant| format!("{typed} → {meant}")),
            self.about_tail
        )
    }

    /// Bot profile line (up to 120 characters).
    pub fn short_about(&self) -> String {
        let (typed, meant) = self.examples[0];
        format!("{}: {typed} → {meant}", self.short)
    }
}

/// Whether a whole message is the word "settings" in any of our languages.
pub fn is_settings_word(text: &str) -> bool {
    let text = text.trim().to_lowercase();
    crate::layouts::ALL_LANGS
        .iter()
        .any(|l| texts(*l).settings_word == text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detection::{DetectionConfig, Engine};
    use crate::layouts::ALL_LANGS;

    #[test]
    fn detects_the_app_language() {
        assert_eq!(detect(Some("ru")), Lang::Ru);
        assert_eq!(detect(Some("de-AT")), Lang::De);
        assert_eq!(detect(Some("FR_ca")), Lang::Fr);
        assert_eq!(detect(Some("iw")), Lang::He);
        assert_eq!(detect(Some("pt-br")), Lang::En);
        assert_eq!(detect(Some("")), Lang::En);
        assert_eq!(detect(None), Lang::En);
    }

    #[test]
    fn every_language_has_its_own_texts() {
        for lang in ALL_LANGS {
            assert_eq!(texts(lang).lang, lang);
        }
    }

    #[test]
    fn telegram_limits_are_respected() {
        for lang in ALL_LANGS {
            let t = texts(lang);
            let utf16 = |s: &str| s.encode_utf16().count();
            assert!(
                utf16(&t.short_about()) <= 120,
                "{lang}: {}",
                t.short_about()
            );
            assert!(utf16(&t.about()) <= 512, "{lang}: {}", t.about());
            for toast in [t.flipped_none, t.admins_only, t.save_failed, t.muted] {
                assert!(utf16(toast) <= 200, "{lang}: {toast}");
            }
        }
    }

    #[test]
    fn placeholders_survive_translation() {
        for lang in ALL_LANGS {
            let t = texts(lang);
            for one in [
                t.correction_btn,
                t.targets_btn,
                t.replace_btn,
                t.bot_lang_btn,
                t.exceptions_btn,
                t.target_removed,
                t.target_added,
                t.target_added_all,
                t.flipped,
                t.exception_added,
                t.exception_removed,
                t.stats_total,
                t.stats_last,
                t.help_html,
                t.bot_lang_auto,
            ] {
                assert_eq!(one.matches("{}").count(), 1, "{lang}: {one}");
            }
            for ago in t.ago {
                assert_eq!(ago.matches("{}").count(), 1, "{lang}: {ago}");
            }
            assert_eq!(t.correction_text.matches("{}").count(), 2, "{lang}");
            for html in [t.help_html, t.correction_group_html, t.replace_rights_html] {
                for tag in ["b", "i"] {
                    assert_eq!(
                        html.matches(&format!("<{tag}>")).count(),
                        html.matches(&format!("</{tag}>")).count(),
                        "{lang}: {html}"
                    );
                }
            }
            for command in ["/l", "/settings", "/on", "/off"] {
                assert!(t.help_html.contains(command), "{lang}: no {command}");
            }
        }
    }

    #[test]
    fn engine_really_fixes_the_examples() {
        let engine = Engine::new(DetectionConfig::default(), ALL_LANGS.to_vec());
        for lang in ALL_LANGS {
            for (typed, meant) in texts(lang).examples {
                let fixed = engine.analyze(typed, None).map(|c| c.text);
                assert_eq!(fixed.as_deref(), Some(meant), "{lang}: {typed}");
            }
        }
    }

    #[test]
    fn settings_word_opens_the_menu_in_any_language() {
        assert!(is_settings_word("настройки"));
        assert!(is_settings_word(" Settings "));
        assert!(is_settings_word("Einstellungen"));
        assert!(!is_settings_word("мои настройки"));
    }
}
