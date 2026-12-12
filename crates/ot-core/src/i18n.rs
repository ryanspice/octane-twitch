//! Compile-time translation catalog: English strings are the lookup keys (modeled after Stremio Origin
//! `src/core/i18n.c` and its `es.player.json` catalogs, where the key is the English text itself).
//! English is the implicit fallback: missing keys return the English input unchanged.
//! Lookups use binary search over a sorted static slice with zero heap allocation for [`tr`].

mod es_es;

use std::sync::atomic::{AtomicU8, Ordering};

/// Supported UI languages.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    En = 0,
    EsEs = 1,
}

static LANG: AtomicU8 = AtomicU8::new(Lang::En as u8);

/// Sets the active UI language globally.
pub fn set(l: Lang) {
    LANG.store(l as u8, Ordering::Relaxed);
}

/// Returns the active UI language.
pub fn get() -> Lang {
    match LANG.load(Ordering::Relaxed) {
        1 => Lang::EsEs,
        _ => Lang::En,
    }
}

/// Translates a static English UI string into `lang`, falling back to `en`.
pub fn tr_for(lang: Lang, en: &'static str) -> &'static str {
    match lang {
        Lang::En => en,
        Lang::EsEs => es_es::ES_ES
            .binary_search_by(|(k, _)| k.cmp(&en))
            .map(|i| es_es::ES_ES[i].1)
            .unwrap_or(en),
    }
}

/// Translates a static English UI string into the active language, falling back to `en`.
pub fn tr(en: &'static str) -> &'static str {
    tr_for(get(), en)
}

/// Translates a template string for `lang` and substitutes `{0}`, `{1}`, ... in a single pass.
pub fn trf_for(lang: Lang, en: &'static str, args: &[&str]) -> String {
    let tpl = tr_for(lang, en);
    let extra: usize = args.iter().map(|a| a.len()).sum();
    let mut out = String::with_capacity(tpl.len() + extra);
    let bytes = tpl.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && j < bytes.len() && bytes[j] == b'}' {
                if let Ok(idx) = tpl[i + 1..j].parse::<usize>() {
                    if let Some(arg) = args.get(idx) {
                        out.push_str(arg);
                        i = j + 1;
                        continue;
                    }
                }
            }
        }
        let ch = tpl[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Translates a template string and substitutes `{0}`, `{1}`, ... in a single pass.
pub fn trf(en: &'static str, args: &[&str]) -> String {
    trf_for(get(), en, args)
}

/// Maps a BCP-47 locale tag (e.g. `"es-ES"`, `"es-MX"`, `"es"`, `"en-US"`) to a supported [`Lang`].
pub fn from_locale(tag: &str) -> Lang {
    let t = tag.trim();
    if t.eq_ignore_ascii_case("es")
        || (t.len() >= 3 && t.as_bytes()[..2].eq_ignore_ascii_case(b"es") && matches!(t.as_bytes()[2], b'-' | b'_'))
    {
        Lang::EsEs
    } else {
        Lang::En
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    fn extract_placeholders(s: &str) -> BTreeSet<usize> {
        let mut set = BTreeSet::new();
        let bytes = s.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'{' {
                let mut j = i + 1;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > i + 1 && j < bytes.len() && bytes[j] == b'}' {
                    if let Ok(idx) = s[i + 1..j].parse::<usize>() {
                        set.insert(idx);
                        i = j + 1;
                        continue;
                    }
                }
            }
            i += 1;
        }
        set
    }

    fn collect_rs_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                collect_rs_files(&p, out);
            } else if p.extension().and_then(|e| e.to_str()) == Some("rs") {
                out.push(p);
            }
        }
    }

    /// Extracts string literals passed as the first argument to `tr("...")` or `trf("...")`.
    fn extract_tr_keys(src: &str) -> Vec<String> {
        let mut keys = Vec::new();
        let bytes = src.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            // Skip line comments.
            if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            let matched = if bytes[i..].starts_with(b"tr(\"") {
                Some(4)
            } else if bytes[i..].starts_with(b"trf(\"") {
                Some(5)
            } else {
                None
            };
            if let Some(skip) = matched {
                // Ensure `tr(` / `trf(` is not part of a longer identifier like `str(` or `attr(`.
                let prev_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if !prev_ident {
                    let mut j = i + skip;
                    let mut key = String::new();
                    let mut closed = false;
                    while j < bytes.len() {
                        if bytes[j] == b'\\' && j + 1 < bytes.len() {
                            match bytes[j + 1] {
                                b'"' => key.push('"'),
                                b'\\' => key.push('\\'),
                                b'n' => key.push('\n'),
                                b't' => key.push('\t'),
                                b'r' => key.push('\r'),
                                other => {
                                    key.push('\\');
                                    key.push(other as char);
                                }
                            }
                            j += 2;
                        } else if bytes[j] == b'"' {
                            closed = true;
                            j += 1;
                            break;
                        } else {
                            let ch = src[j..].chars().next().unwrap();
                            key.push(ch);
                            j += ch.len_utf8();
                        }
                    }
                    if closed && !key.is_empty() {
                        keys.push(key);
                    }
                    i = j;
                    continue;
                }
            }
            i += 1;
        }
        keys
    }

    #[test]
    fn table_sorted_unique() {
        for w in es_es::ES_ES.windows(2) {
            assert!(
                w[0].0 < w[1].0,
                "ES_ES must be strictly sorted and unique: {:?} >= {:?}",
                w[0].0,
                w[1].0
            );
        }
    }

    #[test]
    fn placeholders_match() {
        for (k, v) in es_es::ES_ES {
            assert_eq!(
                extract_placeholders(k),
                extract_placeholders(v),
                "placeholder mismatch for key {:?} -> {:?}",
                k,
                v
            );
        }
    }

    #[test]
    fn every_tr_key_translated() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().parent().unwrap();
        let mut files = Vec::new();
        collect_rs_files(&root.join("crates/ot-app/src"), &mut files);
        collect_rs_files(&root.join("crates/ot-core/src"), &mut files);
        let mut missing = BTreeSet::new();
        for f in files {
            if f.ends_with("i18n.rs") || f.ends_with("es_es.rs") {
                continue;
            }
            let src = fs::read_to_string(&f).unwrap();
            for k in extract_tr_keys(&src) {
                if es_es::ES_ES.binary_search_by(|(ek, _)| (*ek).cmp(k.as_str())).is_err() {
                    missing.insert(k);
                }
            }
        }
        assert!(
            missing.is_empty(),
            "missing {} ES_ES translations:\n{}",
            missing.len(),
            missing.into_iter().map(|k| format!("  {k:?}")).collect::<Vec<_>>().join("\n")
        );
    }

    #[test]
    fn fallback_returns_key() {
        let unknown = "__untranslated_test_key__";
        assert_eq!(tr_for(Lang::EsEs, unknown), unknown);
        assert_eq!(trf_for(Lang::EsEs, "Hello {0} ({1})", &["world", "2"]), "Hello world (2)");
        assert_eq!(tr_for(Lang::En, "Options"), "Options");
    }

    #[test]
    fn from_locale_maps_spanish_and_english() {
        assert_eq!(from_locale("es-ES"), Lang::EsEs);
        assert_eq!(from_locale("es-MX"), Lang::EsEs);
        assert_eq!(from_locale("es"), Lang::EsEs);
        assert_eq!(from_locale("en-US"), Lang::En);
        assert_eq!(from_locale("de-DE"), Lang::En);
        assert_eq!(from_locale(""), Lang::En);
    }
}
