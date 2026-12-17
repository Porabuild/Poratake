use std::collections::BTreeSet;

use poratake_daemon_common::tesseract::ENGLISH;

#[cfg(target_os = "linux")]
const LOCALE_VARIABLES: [&str; 3] = ["LC_ALL", "LC_MESSAGES", "LANG"];

#[cfg(target_os = "linux")]
pub fn system_locale() -> Option<String> {
    LOCALE_VARIABLES
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
}

pub fn automatic(locale: Option<&str>) -> Vec<&'static str> {
    let mut languages: Vec<&'static str> = locale.and_then(locale_language).into_iter().collect();
    if !languages.contains(&ENGLISH) {
        languages.push(ENGLISH);
    }
    languages
}

pub fn installed_selection(preferred: &[&str], installed: &BTreeSet<String>) -> Vec<String> {
    preferred
        .iter()
        .filter(|language| installed.contains(**language))
        .map(|language| language.to_string())
        .collect()
}

pub fn locale_language(locale: &str) -> Option<&'static str> {
    let locale = Locale::parse(locale)?;
    match locale.language.as_str() {
        "zh" | "zho" | "chi" => Some(chinese(&locale)),
        "sr" | "srp" => Some(if locale.is_latin() { "srp_latn" } else { "srp" }),
        "uz" | "uzb" => Some(if locale.is_cyrillic() {
            "uzb_cyrl"
        } else {
            "uzb"
        }),
        "az" | "aze" => azerbaijani(&locale),
        "pa" | "pan" => (locale.region.as_deref() != Some("pk")).then_some("pan"),
        "sd" | "snd" => (!locale.is_devanagari()).then_some("snd"),
        language => iso_639_language(language),
    }
}

struct Locale {
    language: String,
    script: Option<String>,
    region: Option<String>,
    modifier: Option<String>,
}

impl Locale {
    fn parse(value: &str) -> Option<Self> {
        let (value, modifier) = match value.split_once('@') {
            Some((value, modifier)) => (value, Some(modifier.to_ascii_lowercase())),
            None => (value, None),
        };
        let value = value.split('.').next().unwrap_or_default();
        let mut parts = value.split(['_', '-']).map(str::to_ascii_lowercase);
        let language = parts.next().filter(|language| {
            (2..=3).contains(&language.len()) && language.bytes().all(|b| b.is_ascii_alphabetic())
        })?;
        let mut script = None;
        let mut region = None;
        for part in parts {
            match part.len() {
                4 => script = Some(part),
                2 | 3 => region = Some(part),
                _ => {}
            }
        }
        Some(Self {
            language,
            script,
            region,
            modifier,
        })
    }

    fn writes(&self, script: &str, modifier: &str) -> bool {
        self.script.as_deref() == Some(script) || self.modifier.as_deref() == Some(modifier)
    }

    fn is_latin(&self) -> bool {
        self.writes("latn", "latin")
    }

    fn is_cyrillic(&self) -> bool {
        self.writes("cyrl", "cyrillic")
    }

    fn is_devanagari(&self) -> bool {
        self.writes("deva", "devanagari")
    }
}

fn chinese(locale: &Locale) -> &'static str {
    match (locale.script.as_deref(), locale.region.as_deref()) {
        (Some("hant"), _) | (None, Some("tw" | "hk" | "mo")) => "chi_tra",
        _ => "chi_sim",
    }
}

fn azerbaijani(locale: &Locale) -> Option<&'static str> {
    if locale.is_cyrillic() {
        return Some("aze_cyrl");
    }
    (locale.region.as_deref() != Some("ir")).then_some("aze")
}

fn iso_639_language(language: &str) -> Option<&'static str> {
    Some(match language {
        "af" | "afr" => "afr",
        "am" | "amh" => "amh",
        "ar" | "ara" => "ara",
        "as" | "asm" => "asm",
        "be" | "bel" => "bel",
        "bn" | "ben" => "ben",
        "bo" | "bod" | "tib" => "bod",
        "bs" | "bos" => "bos",
        "br" | "bre" => "bre",
        "bg" | "bul" => "bul",
        "ca" | "cat" => "cat",
        "ceb" => "ceb",
        "cs" | "ces" | "cze" => "ces",
        "chr" => "chr",
        "co" | "cos" => "cos",
        "cy" | "cym" | "wel" => "cym",
        "da" | "dan" => "dan",
        "de" | "deu" | "ger" => "deu",
        "dv" | "div" => "div",
        "dz" | "dzo" => "dzo",
        "el" | "ell" | "gre" => "ell",
        "en" | "eng" => "eng",
        "eo" | "epo" => "epo",
        "et" | "est" => "est",
        "eu" | "eus" | "baq" => "eus",
        "fo" | "fao" => "fao",
        "fa" | "fas" | "per" => "fas",
        "fil" | "tl" | "tgl" => "fil",
        "fi" | "fin" => "fin",
        "fr" | "fra" | "fre" => "fra",
        "fy" | "fry" => "fry",
        "gd" | "gla" => "gla",
        "ga" | "gle" => "gle",
        "gl" | "glg" => "glg",
        "gu" | "guj" => "guj",
        "ht" | "hat" => "hat",
        "he" | "iw" | "heb" => "heb",
        "hi" | "hin" => "hin",
        "hr" | "hrv" => "hrv",
        "hu" | "hun" => "hun",
        "hy" | "hye" | "arm" => "hye",
        "iu" | "iku" => "iku",
        "id" | "in" | "ind" => "ind",
        "is" | "isl" | "ice" => "isl",
        "it" | "ita" => "ita",
        "jv" | "jav" => "jav",
        "ja" | "jpn" => "jpn",
        "kn" | "kan" => "kan",
        "ka" | "kat" | "geo" => "kat",
        "kk" | "kaz" => "kaz",
        "km" | "khm" => "khm",
        "ky" | "kir" => "kir",
        "ku" | "kmr" => "kmr",
        "ko" | "kor" => "kor",
        "lo" | "lao" => "lao",
        "la" | "lat" => "lat",
        "lv" | "lav" => "lav",
        "lt" | "lit" => "lit",
        "lb" | "ltz" => "ltz",
        "ml" | "mal" => "mal",
        "mr" | "mar" => "mar",
        "mk" | "mkd" | "mac" => "mkd",
        "mt" | "mlt" => "mlt",
        "mn" | "mon" => "mon",
        "mi" | "mri" | "mao" => "mri",
        "ms" | "msa" | "may" => "msa",
        "my" | "mya" | "bur" => "mya",
        "ne" | "nep" => "nep",
        "nl" | "nld" | "dut" => "nld",
        "no" | "nb" | "nn" | "nor" | "nob" | "nno" => "nor",
        "oc" | "oci" => "oci",
        "or" | "ori" => "ori",
        "pl" | "pol" => "pol",
        "pt" | "por" => "por",
        "ps" | "pus" => "pus",
        "qu" | "que" => "que",
        "ro" | "mo" | "ron" | "rum" => "ron",
        "ru" | "rus" => "rus",
        "sa" | "san" => "san",
        "si" | "sin" => "sin",
        "sk" | "slk" | "slo" => "slk",
        "sl" | "slv" => "slv",
        "es" | "spa" => "spa",
        "sq" | "sqi" | "alb" => "sqi",
        "su" | "sun" => "sun",
        "sw" | "swa" => "swa",
        "sv" | "swe" => "swe",
        "syr" => "syr",
        "ta" | "tam" => "tam",
        "tt" | "tat" => "tat",
        "te" | "tel" => "tel",
        "tg" | "tgk" => "tgk",
        "th" | "tha" => "tha",
        "ti" | "tir" => "tir",
        "to" | "ton" => "ton",
        "tr" | "tur" => "tur",
        "ug" | "uig" => "uig",
        "uk" | "ukr" => "ukr",
        "ur" | "urd" => "urd",
        "vi" | "vie" => "vie",
        "yi" | "yid" => "yid",
        "yo" | "yor" => "yor",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const TESSDATA_FAST_4_1_0: [&str; 125] = [
        "afr",
        "amh",
        "ara",
        "asm",
        "aze",
        "aze_cyrl",
        "bel",
        "ben",
        "bod",
        "bos",
        "bre",
        "bul",
        "cat",
        "ceb",
        "ces",
        "chi_sim",
        "chi_sim_vert",
        "chi_tra",
        "chi_tra_vert",
        "chr",
        "cos",
        "cym",
        "dan",
        "deu",
        "div",
        "dzo",
        "ell",
        "eng",
        "enm",
        "epo",
        "equ",
        "est",
        "eus",
        "fao",
        "fas",
        "fil",
        "fin",
        "fra",
        "frk",
        "frm",
        "fry",
        "gla",
        "gle",
        "glg",
        "grc",
        "guj",
        "hat",
        "heb",
        "hin",
        "hrv",
        "hun",
        "hye",
        "iku",
        "ind",
        "isl",
        "ita",
        "ita_old",
        "jav",
        "jpn",
        "jpn_vert",
        "kan",
        "kat",
        "kat_old",
        "kaz",
        "khm",
        "kir",
        "kmr",
        "kor",
        "kor_vert",
        "lao",
        "lat",
        "lav",
        "lit",
        "ltz",
        "mal",
        "mar",
        "mkd",
        "mlt",
        "mon",
        "mri",
        "msa",
        "mya",
        "nep",
        "nld",
        "nor",
        "oci",
        "ori",
        "osd",
        "pan",
        "pol",
        "por",
        "pus",
        "que",
        "ron",
        "rus",
        "san",
        "sin",
        "slk",
        "slv",
        "snd",
        "spa",
        "spa_old",
        "sqi",
        "srp",
        "srp_latn",
        "sun",
        "swa",
        "swe",
        "syr",
        "tam",
        "tat",
        "tel",
        "tgk",
        "tha",
        "tir",
        "ton",
        "tur",
        "uig",
        "ukr",
        "urd",
        "uzb",
        "uzb_cyrl",
        "vie",
        "yid",
        "yor",
    ];

    const UNREACHABLE_FROM_LOCALES: [&str; 13] = [
        "chi_sim_vert",
        "chi_tra_vert",
        "enm",
        "equ",
        "frk",
        "frm",
        "grc",
        "ita_old",
        "jpn_vert",
        "kat_old",
        "kor_vert",
        "osd",
        "spa_old",
    ];

    fn locales_for(code: &str) -> Vec<String> {
        let three_letter = code.split('_').next().unwrap_or(code).to_string();
        vec![code.to_string(), three_letter]
    }

    #[test]
    fn maps_common_posix_locales_to_tessdata_codes() {
        for (locale, expected) in [
            ("ru_RU.UTF-8", Some("rus")),
            ("de_DE.UTF-8", Some("deu")),
            ("de_AT", Some("deu")),
            ("en_US.UTF-8", Some("eng")),
            ("pt_BR.UTF-8", Some("por")),
            ("uk_UA.UTF-8", Some("ukr")),
            ("ja_JP.UTF-8", Some("jpn")),
            ("ko_KR.UTF-8", Some("kor")),
            ("zh_CN.UTF-8", Some("chi_sim")),
            ("zh_SG.UTF-8", Some("chi_sim")),
            ("zh_TW.UTF-8", Some("chi_tra")),
            ("zh_HK.UTF-8", Some("chi_tra")),
            ("zh_MO", Some("chi_tra")),
            ("zh-Hant", Some("chi_tra")),
            ("zh-Hans-HK", Some("chi_sim")),
            ("sr_RS.UTF-8", Some("srp")),
            ("sr_RS.UTF-8@latin", Some("srp_latn")),
            ("sr-Latn-RS", Some("srp_latn")),
            ("uz_UZ.UTF-8", Some("uzb")),
            ("uz_UZ.UTF-8@cyrillic", Some("uzb_cyrl")),
            ("az_AZ.UTF-8", Some("aze")),
            ("az_IR.UTF-8", None),
            ("pa_IN.UTF-8", Some("pan")),
            ("pa_PK.UTF-8", None),
            ("sd_PK.UTF-8", Some("snd")),
            ("sd_IN.UTF-8@devanagari", None),
            ("nb_NO.UTF-8", Some("nor")),
            ("nn_NO.UTF-8", Some("nor")),
            ("tl_PH.UTF-8", Some("fil")),
            ("fil_PH.UTF-8", Some("fil")),
            ("he_IL.UTF-8", Some("heb")),
            ("ku_TR.UTF-8", Some("kmr")),
            ("ca_ES.UTF-8@valencia", Some("cat")),
            ("C", None),
            ("C.UTF-8", None),
            ("POSIX", None),
            ("", None),
            ("tlh", None),
        ] {
            assert_eq!(locale_language(locale), expected, "{locale}");
        }
    }

    #[test]
    fn maps_only_to_codes_published_in_tessdata_fast() {
        let mut reached = BTreeSet::new();
        for code in TESSDATA_FAST_4_1_0 {
            for locale in locales_for(code) {
                if let Some(mapped) = locale_language(&locale) {
                    assert!(
                        TESSDATA_FAST_4_1_0.contains(&mapped),
                        "{locale} -> {mapped}"
                    );
                    reached.insert(mapped);
                }
            }
        }
        reached.insert(locale_language("zh_TW").expect("traditional Chinese"));
        let unreached: Vec<_> = TESSDATA_FAST_4_1_0
            .into_iter()
            .filter(|code| !reached.contains(code) && !UNREACHABLE_FROM_LOCALES.contains(code))
            .collect();
        assert_eq!(unreached, Vec::<&str>::new());
    }

    #[test]
    fn automatic_selection_adds_english_after_the_locale_language() {
        assert_eq!(automatic(Some("ru_RU.UTF-8")), vec!["rus", "eng"]);
        assert_eq!(automatic(Some("en_GB.UTF-8")), vec!["eng"]);
        assert_eq!(automatic(Some("C")), vec!["eng"]);
        assert_eq!(automatic(None), vec!["eng"]);
    }

    #[test]
    fn keeps_only_installed_languages_in_preference_order() {
        let installed: BTreeSet<String> = ["eng", "deu", "osd"].map(String::from).into();

        assert_eq!(
            installed_selection(&["rus", "eng"], &installed),
            vec!["eng".to_string()]
        );
        assert_eq!(
            installed_selection(&["deu", "eng"], &installed),
            vec!["deu".to_string(), "eng".to_string()]
        );
        assert_eq!(
            installed_selection(&["jpn"], &BTreeSet::new()),
            Vec::<String>::new()
        );
    }
}
