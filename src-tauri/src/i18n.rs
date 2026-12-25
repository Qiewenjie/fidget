//! The language the character is asked to speak in. The interface is in
//! Simplified Chinese. `--lang` overrides the saved setting; System uses the
//! machine's locale.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

const FLAG: &str = "--lang";

/// A language Settings offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    Fr,
    Es,
    Zh,
}

impl Lang {
    /// The languages offered by Settings and accepted by `--lang`.
    pub const ALL: [Lang; 4] = [Lang::Zh, Lang::En, Lang::Fr, Lang::Es];

    /// The tag saved in settings and taken by `--lang`.
    pub fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::Fr => "fr",
            Lang::Es => "es",
            Lang::Zh => "zh",
        }
    }

    /// The name Settings shows, in the language itself.
    pub fn endonym(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Fr => "Français",
            Lang::Es => "Español",
            Lang::Zh => "简体中文",
        }
    }

    /// The name the Director prompt uses.
    pub fn english_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::Fr => "French",
            Lang::Es => "Spanish",
            Lang::Zh => "Simplified Chinese",
        }
    }

    /// The language of a locale tag such as `fr-CA` or `es_ES.UTF-8`.
    pub fn parse(tag: &str) -> Option<Self> {
        let primary = tag
            .trim()
            .split(['-', '_', '.', '@'])
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        Self::ALL.into_iter().find(|lang| lang.code() == primary)
    }

    fn index(self) -> u8 {
        self as u8
    }
}

static CURRENT: AtomicU8 = AtomicU8::new(0);

fn current() -> Lang {
    let index = CURRENT.load(Ordering::Relaxed);
    Lang::ALL
        .into_iter()
        .find(|lang| lang.index() == index)
        .unwrap_or(Lang::En)
}

/// The language a wake asks for, `None` for English, which needs no rule.
pub fn reply_language() -> Option<&'static str> {
    match current() {
        Lang::En => None,
        other => Some(other.english_name()),
    }
}

/// The `--lang` this process was launched with, if it names a language.
pub fn flag() -> Option<Lang> {
    static FLAG_LANG: OnceLock<Option<Lang>> = OnceLock::new();
    *FLAG_LANG.get_or_init(|| match flag_value(std::env::args().skip(1)) {
        Some(value) => {
            let parsed = Lang::parse(&value);
            if parsed.is_none() {
                eprintln!("language: --lang {value} must be zh, en, fr, or es; ignoring it");
            }
            parsed
        }
        None => None,
    })
}

fn flag_value(args: impl Iterator<Item = String>) -> Option<String> {
    let mut args = args;
    while let Some(arg) = args.next() {
        if arg == FLAG {
            return args.next();
        }
        if let Some(value) = arg.strip_prefix("--lang=") {
            return Some(value.to_string());
        }
    }
    None
}

fn system() -> Lang {
    sys_locale::get_locales()
        .find_map(|tag| Lang::parse(&tag))
        .unwrap_or(Lang::En)
}

fn resolve(flag: Option<Lang>, setting: &str, system: Lang) -> Lang {
    flag.or_else(|| Lang::parse(setting)).unwrap_or(system)
}

/// Make `setting`, under `--lang` and over the system locale, the language
/// every later wake reads.
pub fn apply(setting: &str) {
    CURRENT.store(
        resolve(flag(), setting, system()).index(),
        Ordering::Relaxed,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_and_names() {
        assert_eq!(Lang::parse("fr-CA"), Some(Lang::Fr));
        assert_eq!(Lang::parse("es_ES.UTF-8"), Some(Lang::Es));
        assert_eq!(Lang::parse("EN-gb"), Some(Lang::En));
        assert_eq!(Lang::parse("de"), None);
        assert_eq!(Lang::Fr.english_name(), "French");
        assert_eq!(Lang::parse("zh-CN"), Some(Lang::Zh));
        assert_eq!(Lang::Zh.endonym(), "简体中文");
        assert_eq!(Lang::Zh.english_name(), "Simplified Chinese");
    }

    #[test]
    fn command_line_overrides_saved_language_over_system_locale() {
        assert_eq!(resolve(Some(Lang::Fr), "es", Lang::En), Lang::Fr);
        assert_eq!(resolve(None, "es", Lang::Fr), Lang::Es);
        assert_eq!(resolve(None, "en", Lang::Fr), Lang::En);
        assert_eq!(resolve(None, "", Lang::Fr), Lang::Fr);
    }

    #[test]
    fn language_flag_accepts_both_spellings() {
        assert_eq!(
            flag_value(["--lang=es".to_string()].into_iter()),
            Some("es".to_string())
        );
        assert_eq!(
            flag_value(["--lang".to_string(), "fr".to_string()].into_iter()),
            Some("fr".to_string())
        );
    }
}
