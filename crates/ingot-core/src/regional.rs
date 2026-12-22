use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegionalSettings {
    pub input_locale: String,
    pub user_locale: String,
    pub system_locale: String,
    pub time_zone: String,
    pub source: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MacInputSource {
    pub kind: String,
    pub layout_name: Option<String>,
    pub bundle_id: Option<String>,
    pub input_mode: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MacFacts {
    pub apple_locale: Option<String>,
    pub apple_languages: Vec<String>,
    pub input_sources: Vec<MacInputSource>,
    pub time_zone: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinuxFacts {
    pub locale: Option<String>,
    pub xkb_layouts: Vec<(String, String)>,
    pub time_zone: Option<String>,
}

pub const MAX_INPUT_PROFILES: usize = 16;
pub const FALLBACK_INPUT_PROFILE: &str = "0409:00000409";

const ZONES: &str = include_str!("../data/windows_zones.tsv");
const LOCALES: &str = include_str!("../data/windows_locales.tsv");
const INPUT_DEFAULTS: &str = include_str!("../data/windows_input_defaults.tsv");

const LANGUAGE_DEFAULTS: &[(&str, &str)] =
    &[("bs", "bs-Latn-BA"), ("es", "es-ES"), ("sr", "sr-Latn-RS"), ("zh", "zh-CN")];

#[derive(Clone, Copy)]
enum Kbd {
    Locale(&'static str),
    Profile(&'static str),
}

use Kbd::{Locale as L, Profile as P};

const APPLE_LAYOUTS: &[(&str, Kbd)] = &[
    ("us", L("en-US")),
    ("abc", L("en-US")),
    ("usextended", L("en-US")),
    ("abcextended", L("en-US")),
    ("usinternationalpc", P("0409:00020409")),
    ("dvorak", P("0409:00010409")),
    ("dvorakqwertycmd", P("0409:00010409")),
    ("british", L("en-GB")),
    ("britishpc", L("en-GB")),
    ("australian", L("en-AU")),
    ("canadian", L("en-CA")),
    ("irish", L("en-IE")),
    ("canadianfrenchcsa", L("fr-CA")),
    ("canadianfrenchpc", L("fr-CA")),
    ("german", L("de-DE")),
    ("swissgerman", L("de-CH")),
    ("austrian", L("de-AT")),
    ("french", L("fr-FR")),
    ("frenchpc", L("fr-FR")),
    ("frenchnumerical", L("fr-FR")),
    ("belgian", L("fr-BE")),
    ("swissfrench", L("fr-CH")),
    ("ukrainian", L("uk-UA")),
    ("ukrainianpc", L("uk-UA")),
    ("russian", L("ru-RU")),
    ("russianwin", L("ru-RU")),
    ("russianpc", L("ru-RU")),
    ("russianphonetic", P("0419:00020419")),
    ("polishpro", L("pl-PL")),
    ("polish", P("0415:00010415")),
    ("spanish", L("es-ES")),
    ("spanishiso", L("es-ES")),
    ("latinamerican", L("es-MX")),
    ("italian", L("it-IT")),
    ("italianpro", L("it-IT")),
    ("portuguese", L("pt-PT")),
    ("brazilian", L("pt-BR")),
    ("brazilianpro", L("pt-BR")),
    ("brazilianabnt2", P("0416:00010416")),
    ("czech", L("cs-CZ")),
    ("czechqwerty", P("0405:00010405")),
    ("turkishqwerty", L("tr-TR")),
    ("turkishqwertypc", L("tr-TR")),
    ("turkish", P("041F:0001041F")),
    ("turkishstandard", P("041F:0001041F")),
    ("swedish", L("sv-SE")),
    ("swedishpro", L("sv-SE")),
    ("norwegian", L("nb-NO")),
    ("norwegianextended", L("nb-NO")),
    ("danish", L("da-DK")),
    ("finnish", L("fi-FI")),
    ("finnishextended", L("fi-FI")),
    ("dutch", L("nl-NL")),
    ("hungarian", L("hu-HU")),
    ("hungarianqwerty", L("hu-HU")),
    ("greek", L("el-GR")),
    ("belarusian", L("be-BY")),
    ("kazakh", L("kk-KZ")),
    ("romanian", L("ro-RO")),
    ("romanianstandard", L("ro-RO")),
    ("slovak", L("sk-SK")),
    ("slovakqwerty", L("sk-SK")),
    ("bulgarian", L("bg-BG")),
    ("bulgarianphonetic", L("bg-BG")),
    ("lithuanian", L("lt-LT")),
    ("latvian", L("lv-LV")),
    ("estonian", L("et-EE")),
    ("croatian", L("hr-HR")),
    ("croatianpc", L("hr-HR")),
    ("slovenian", L("sl-SI")),
    ("serbian", L("sr-Cyrl-RS")),
    ("serbianlatin", L("sr-Latn-RS")),
    ("hebrew", L("he-IL")),
    ("hebrewpc", L("he-IL")),
    ("arabic", L("ar-SA")),
    ("arabicpc", L("ar-SA")),
    ("icelandic", L("is-IS")),
    ("vietnamese", L("vi-VN")),
    ("thai", L("th-TH")),
    ("georgianqwerty", L("ka-GE")),
    ("armenianhmqwerty", L("hy-AM")),
];

const APPLE_INPUT_METHODS: &[(&str, Kbd)] = &[
    (
        "com.apple.inputmethod.scim.wbx",
        P("0804:{6A498709-E00B-4C45-A018-8F9E4081AE40}{82590C13-F4DD-44F4-BA1D-8667246FDF8E}"),
    ),
    (
        "com.apple.inputmethod.tcim.cangjie",
        P("0404:{531FDEBF-9B4C-4A43-A2AA-960E8FCDC732}{4BDF9F03-C7D3-11D4-B2AB-0080C882687E}"),
    ),
    ("com.apple.inputmethod.kotoeri", L("ja-JP")),
    ("com.apple.inputmethod.japanese", L("ja-JP")),
    ("com.apple.inputmethod.korean", L("ko-KR")),
    ("com.apple.inputmethod.scim", L("zh-CN")),
    ("com.apple.inputmethod.tcim", L("zh-TW")),
];

const XKB_LAYOUTS: &[(&str, &str, Kbd)] = &[
    ("us", "", L("en-US")),
    ("us", "dvorak", P("0409:00010409")),
    ("us", "intl", P("0409:00020409")),
    ("us", "alt-intl", P("0409:00020409")),
    ("gb", "", L("en-GB")),
    ("ie", "", L("en-IE")),
    ("de", "", L("de-DE")),
    ("at", "", L("de-AT")),
    ("ch", "", L("de-CH")),
    ("ch", "fr", L("fr-CH")),
    ("fr", "", L("fr-FR")),
    ("be", "", L("fr-BE")),
    ("ca", "", L("fr-CA")),
    ("ua", "", L("uk-UA")),
    ("ru", "", L("ru-RU")),
    ("ru", "phonetic", P("0419:00020419")),
    ("by", "", L("be-BY")),
    ("pl", "", L("pl-PL")),
    ("es", "", L("es-ES")),
    ("latam", "", L("es-MX")),
    ("it", "", L("it-IT")),
    ("pt", "", L("pt-PT")),
    ("br", "", L("pt-BR")),
    ("br", "abnt2", P("0416:00010416")),
    ("cz", "", L("cs-CZ")),
    ("cz", "qwerty", P("0405:00010405")),
    ("sk", "", L("sk-SK")),
    ("tr", "", L("tr-TR")),
    ("tr", "f", P("041F:0001041F")),
    ("jp", "", L("ja-JP")),
    ("kr", "", L("ko-KR")),
    ("cn", "", L("zh-CN")),
    ("tw", "", L("zh-TW")),
    ("se", "", L("sv-SE")),
    ("no", "", L("nb-NO")),
    ("dk", "", L("da-DK")),
    ("fi", "", L("fi-FI")),
    ("nl", "", L("nl-NL")),
    ("hu", "", L("hu-HU")),
    ("gr", "", L("el-GR")),
    ("kz", "", L("kk-KZ")),
    ("ro", "", L("ro-RO")),
    ("bg", "", L("bg-BG")),
    ("lt", "", L("lt-LT")),
    ("lv", "", L("lv-LV")),
    ("ee", "", L("et-EE")),
    ("hr", "", L("hr-HR")),
    ("si", "", L("sl-SI")),
    ("rs", "", L("sr-Cyrl-RS")),
    ("rs", "latin", L("sr-Latn-RS")),
    ("il", "", L("he-IL")),
    ("is", "", L("is-IS")),
    ("vn", "", L("vi-VN")),
    ("th", "", L("th-TH")),
    ("ge", "", L("ka-GE")),
    ("am", "", L("hy-AM")),
    ("ara", "", L("ar-SA")),
];

struct Tables {
    zones: HashMap<String, &'static str>,
    windows_zones: Vec<&'static str>,
    locales: HashMap<String, (&'static str, u16)>,
    sorted_locales: Vec<(&'static str, u16)>,
    inputs: HashMap<String, &'static str>,
    sorted_inputs: Vec<(&'static str, &'static str)>,
}

fn pairs(data: &'static str) -> impl Iterator<Item = (&'static str, &'static str)> {
    data.lines().filter_map(|l| l.split_once('\t'))
}

fn tables() -> &'static Tables {
    static TABLES: OnceLock<Tables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut zones = HashMap::new();
        let mut windows_zones = Vec::new();
        for (iana, win) in pairs(ZONES) {
            zones.insert(iana.to_ascii_lowercase(), win);
            windows_zones.push(win);
        }
        windows_zones.sort_unstable();
        windows_zones.dedup();
        let mut locales = HashMap::new();
        let mut sorted_locales = Vec::new();
        for (tag, lcid) in pairs(LOCALES) {
            if let Ok(v) = u16::from_str_radix(lcid, 16) {
                locales.insert(tag.to_ascii_lowercase(), (tag, v));
                sorted_locales.push((tag, v));
            }
        }
        let sorted_inputs: Vec<(&'static str, &'static str)> = pairs(INPUT_DEFAULTS).collect();
        let inputs = sorted_inputs.iter().map(|(t, p)| (t.to_ascii_lowercase(), *p)).collect();
        Tables { zones, windows_zones, locales, sorted_locales, inputs, sorted_inputs }
    })
}

pub fn windows_time_zone_for_iana(iana: &str) -> Option<&'static str> {
    let name = iana.trim().trim_start_matches(':');
    tables().zones.get(&name.to_ascii_lowercase()).copied()
}

pub fn windows_time_zone(id: &str) -> Option<&'static str> {
    tables().windows_zones.iter().copied().find(|z| z.eq_ignore_ascii_case(id))
}

pub fn windows_time_zones() -> &'static [&'static str] {
    &tables().windows_zones
}

pub fn windows_locale(tag: &str) -> Option<&'static str> {
    tables().locales.get(&tag.to_ascii_lowercase()).map(|(t, _)| *t)
}

pub fn windows_locale_lcid(tag: &str) -> Option<u16> {
    tables().locales.get(&tag.to_ascii_lowercase()).map(|(_, v)| *v)
}

pub fn windows_locales() -> impl Iterator<Item = &'static str> {
    tables().sorted_locales.iter().map(|(t, _)| *t)
}

pub fn language_default_locale(language: &str) -> Option<&'static str> {
    let lang = language.to_ascii_lowercase();
    if let Some((_, tag)) = LANGUAGE_DEFAULTS.iter().find(|(l, _)| *l == lang) {
        return windows_locale(tag);
    }
    let t = tables();
    let same_language = |tag: &str| tag.split('-').next().is_some_and(|l| l.eq_ignore_ascii_case(&lang));
    let first = t.sorted_locales.iter().find(|(tag, _)| same_language(tag))?;
    let primary = first.1 & 0x03FF;
    t.sorted_locales
        .iter()
        .find(|(tag, v)| *v == (0x0400 | primary) && same_language(tag))
        .or(Some(first))
        .map(|(tag, _)| *tag)
}

pub fn default_input_profile(locale: &str) -> Option<&'static str> {
    let t = tables();
    if let Some(p) = t.inputs.get(&locale.to_ascii_lowercase()) {
        return Some(p);
    }
    let lang = locale.split('-').next()?;
    if let Some(fallback) = language_default_locale(lang)
        && let Some(p) = t.inputs.get(&fallback.to_ascii_lowercase())
    {
        return Some(p);
    }
    t.sorted_inputs
        .iter()
        .find(|(tag, _)| tag.split('-').next().is_some_and(|l| l.eq_ignore_ascii_case(lang)))
        .map(|(_, p)| *p)
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_guid_braced(s: &str) -> bool {
    let Some(inner) = s.strip_prefix('{').and_then(|r| r.strip_suffix('}')) else {
        return false;
    };
    let parts: Vec<&str> = inner.split('-').collect();
    parts.len() == 5 && [8, 4, 4, 4, 12].iter().zip(&parts).all(|(n, p)| is_hex(p, *n))
}

pub fn is_input_profile(s: &str) -> bool {
    let Some((lang, kbd)) = s.split_once(':') else {
        return false;
    };
    if !is_hex(lang, 4) || lang == "0000" {
        return false;
    }
    if is_hex(kbd, 8) {
        return kbd != "00000000";
    }
    kbd.is_ascii() && kbd.len() == 76 && is_guid_braced(&kbd[..38]) && is_guid_braced(&kbd[38..])
}

pub fn is_ime_profile(s: &str) -> bool {
    s.contains('{')
}

pub fn checked_input_locale(value: &str) -> Result<String, String> {
    let mut out: Vec<String> = Vec::new();
    for item in value.split(';') {
        let item = item.trim();
        let canonical = if is_input_profile(item) {
            let (lang, kbd) = item.split_once(':').unwrap_or_default();
            format!("{}:{}", lang.to_ascii_uppercase(), kbd.to_ascii_uppercase())
        } else if let Some(tag) = windows_locale(item) {
            tag.to_string()
        } else {
            return Err(format!("\"{}\" is not a Windows input profile or locale name.", printable(item)));
        };
        if !out.iter().any(|o| o.eq_ignore_ascii_case(&canonical)) {
            out.push(canonical);
        }
    }
    if out.is_empty() {
        return Err("No keyboard layout was given.".to_string());
    }
    if out.len() > MAX_INPUT_PROFILES {
        return Err(format!("At most {MAX_INPUT_PROFILES} keyboard layouts can be set."));
    }
    Ok(out.join(";"))
}

fn printable(s: &str) -> String {
    s.chars().take(64).map(|c| if c.is_control() { '?' } else { c }).collect()
}

pub fn checked(r: &RegionalSettings) -> Result<RegionalSettings, String> {
    let user_locale = windows_locale(r.user_locale.trim())
        .ok_or_else(|| format!("\"{}\" is not a Windows locale.", printable(&r.user_locale)))?;
    let system_locale = windows_locale(r.system_locale.trim())
        .ok_or_else(|| format!("\"{}\" is not a Windows locale.", printable(&r.system_locale)))?;
    let input_locale = checked_input_locale(&r.input_locale)?;
    let time_zone = if r.time_zone.trim().is_empty() {
        String::new()
    } else {
        windows_time_zone(r.time_zone.trim())
            .ok_or_else(|| format!("\"{}\" is not a Windows time zone.", printable(&r.time_zone)))?
            .to_string()
    };
    Ok(RegionalSettings {
        input_locale,
        user_locale: user_locale.to_string(),
        system_locale: system_locale.to_string(),
        time_zone,
        source: r.source.clone(),
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LocaleParts {
    language: String,
    script: Option<String>,
    region: Option<String>,
}

fn parse_locale(raw: &str) -> Option<LocaleParts> {
    let raw = raw.trim();
    let (base, modifier) = match raw.split_once('@') {
        Some((b, m)) => (b, Some(m)),
        None => (raw, None),
    };
    let base = base.split('.').next().unwrap_or("");
    if base.is_empty() || base.eq_ignore_ascii_case("c") || base.eq_ignore_ascii_case("posix") {
        return None;
    }
    let mut parts = base.split(['_', '-']);
    let language = parts.next()?;
    if !(2..=3).contains(&language.len()) || !language.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let mut script = None;
    let mut region = None;
    for p in parts {
        if script.is_none() && region.is_none() && p.len() == 4 && p.bytes().all(|b| b.is_ascii_alphabetic()) {
            let mut s = p.to_ascii_lowercase();
            s[..1].make_ascii_uppercase();
            script = Some(s);
        } else if region.is_none()
            && ((p.len() == 2 && p.bytes().all(|b| b.is_ascii_alphabetic()))
                || (p.len() == 3 && p.bytes().all(|b| b.is_ascii_digit())))
        {
            region = Some(p.to_ascii_uppercase());
        }
    }
    if let Some(m) = modifier {
        for kv in m.split([';', ',']) {
            if let Some(rg) = kv.strip_prefix("rg=")
                && rg.len() >= 2
                && rg[..2].bytes().all(|b| b.is_ascii_alphabetic())
            {
                region = Some(rg[..2].to_ascii_uppercase());
            } else if kv.eq_ignore_ascii_case("latin") && script.is_none() {
                script = Some("Latn".to_string());
            } else if kv.eq_ignore_ascii_case("cyrillic") && script.is_none() {
                script = Some("Cyrl".to_string());
            }
        }
    }
    Some(LocaleParts { language: language.to_ascii_lowercase(), script, region })
}

fn windows_locale_for(p: &LocaleParts, region: Option<&str>) -> Option<&'static str> {
    let region = p.region.as_deref().or(region);
    if let Some(r) = region {
        if let Some(s) = &p.script
            && let Some(t) = windows_locale(&format!("{}-{}-{}", p.language, s, r))
        {
            return Some(t);
        }
        if let Some(t) = windows_locale(&format!("{}-{}", p.language, r)) {
            return Some(t);
        }
        if p.script.is_none() {
            let scripts: &[&str] = if p.language == "sr" { &["Cyrl", "Latn"] } else { &["Latn", "Cyrl"] };
            return scripts.iter().find_map(|s| windows_locale(&format!("{}-{}-{}", p.language, s, r)));
        }
    } else if p.language == "zh" {
        return match p.script.as_deref() {
            Some("Hant") => windows_locale("zh-TW"),
            Some("Hans") => windows_locale("zh-CN"),
            _ => None,
        };
    }
    None
}

pub fn locale_from_posix(raw: &str) -> Option<&'static str> {
    let p = parse_locale(raw)?;
    windows_locale_for(&p, None)
}

struct LocaleChoice {
    tag: &'static str,
    note: String,
}

fn choose_locale(primary: Option<&str>, preferred: &[String]) -> Option<LocaleChoice> {
    let primary_parts = primary.and_then(parse_locale);
    let home_region = primary_parts.as_ref().and_then(|p| p.region.clone());
    if let Some(p) = &primary_parts
        && let Some(tag) = windows_locale_for(p, None)
    {
        return Some(LocaleChoice { tag, note: String::new() });
    }
    let parsed: Vec<LocaleParts> = preferred.iter().filter_map(|l| parse_locale(l)).collect();
    let in_home_region = parsed.iter().find_map(|p| {
        let mut p = p.clone();
        p.region.clone_from(&home_region);
        home_region.as_ref().and_then(|_| windows_locale_for(&p, None))
    });
    if let Some(tag) = in_home_region.or_else(|| parsed.iter().find_map(|p| windows_locale_for(p, None))) {
        let note = match primary {
            Some(raw) => format!(" (no Windows locale for {}; {tag} is in your preferred languages)", raw.trim()),
            None => String::new(),
        };
        return Some(LocaleChoice { tag, note });
    }
    let language = primary_parts
        .as_ref()
        .map(|p| p.language.clone())
        .or_else(|| preferred.iter().find_map(|l| parse_locale(l)).map(|p| p.language))?;
    let tag = language_default_locale(&language)?;
    let note = match primary {
        Some(raw) => format!(" (no Windows locale for {}; using the language default)", raw.trim()),
        None => String::new(),
    };
    Some(LocaleChoice { tag, note })
}

fn kbd_profile(k: Kbd) -> Option<&'static str> {
    match k {
        Kbd::Locale(tag) => default_input_profile(tag),
        Kbd::Profile(p) => Some(p),
    }
}

fn normalize_layout_name(name: &str) -> String {
    let name = name.trim();
    let name = name.strip_prefix("com.apple.keylayout.").unwrap_or(name);
    name.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

pub fn input_profile_for_apple_layout(name: &str) -> Option<&'static str> {
    let key = normalize_layout_name(name);
    APPLE_LAYOUTS.iter().find(|(n, _)| *n == key).and_then(|(_, k)| kbd_profile(*k))
}

pub fn input_profile_for_apple_input_method(id: &str) -> Option<&'static str> {
    let id = id.trim().to_ascii_lowercase();
    APPLE_INPUT_METHODS
        .iter()
        .find(|(prefix, _)| id == *prefix || id.starts_with(&format!("{prefix}.")))
        .and_then(|(_, k)| kbd_profile(*k))
}

pub fn input_profile_for_xkb(layout: &str, variant: &str) -> Option<&'static str> {
    let layout = layout.trim().to_ascii_lowercase();
    let variant = variant.trim().to_ascii_lowercase();
    XKB_LAYOUTS
        .iter()
        .find(|(l, v, _)| *l == layout && *v == variant)
        .or_else(|| XKB_LAYOUTS.iter().find(|(l, v, _)| *l == layout && v.is_empty()))
        .and_then(|(_, _, k)| kbd_profile(*k))
}

fn mac_source_profile(s: &MacInputSource) -> (Option<&'static str>, Option<String>) {
    match s.kind.as_str() {
        "Keyboard Layout" => {
            let name = s.layout_name.clone();
            (name.as_deref().and_then(input_profile_for_apple_layout), name)
        }
        "Input Mode" | "Keyboard Input Method" => {
            let from_mode = s.input_mode.as_deref().and_then(input_profile_for_apple_input_method);
            let profile = from_mode.or_else(|| s.bundle_id.as_deref().and_then(input_profile_for_apple_input_method));
            let label = s
                .input_mode
                .clone()
                .or_else(|| s.bundle_id.clone())
                .map(|id| id.rsplit('.').next().map(str::to_string).unwrap_or(id));
            (profile, label)
        }
        _ => (None, None),
    }
}

fn push_unique(list: &mut Vec<&'static str>, p: &'static str) {
    if !list.contains(&p) {
        list.push(p);
    }
}

fn finish(
    origin: &str,
    locale: LocaleChoice,
    locale_label: Option<&str>,
    mut profiles: Vec<&'static str>,
    keyboard_labels: Vec<String>,
    tz: Option<&str>,
) -> RegionalSettings {
    if profiles.is_empty() {
        push_unique(&mut profiles, default_input_profile(locale.tag).unwrap_or(FALLBACK_INPUT_PROFILE));
    }
    profiles.truncate(MAX_INPUT_PROFILES);
    let time_zone = tz.and_then(windows_time_zone_for_iana).unwrap_or("");
    let mut source = format!("{origin}: format {}", locale_label.unwrap_or(locale.tag));
    if locale_label.is_some_and(|l| !l.replace('_', "-").eq_ignore_ascii_case(locale.tag)) {
        source.push_str(&format!(" \u{2192} {}", locale.tag));
    }
    source.push_str(&locale.note);
    if keyboard_labels.is_empty() {
        source.push_str(", keyboard: language default");
    } else {
        source.push_str(&format!(", keyboards {}", keyboard_labels.join(", ")));
    }
    match (tz, time_zone) {
        (Some(iana), "") => source.push_str(&format!(", time zone {iana} (no Windows equivalent, not set)")),
        (Some(iana), win) => source.push_str(&format!(", time zone {iana} \u{2192} {win}")),
        (None, _) => source.push_str(", time zone unknown (not set)"),
    }
    RegionalSettings {
        input_locale: profiles.join(";"),
        user_locale: locale.tag.to_string(),
        system_locale: locale.tag.to_string(),
        time_zone: time_zone.to_string(),
        source,
    }
}

pub fn regional_from_mac_facts(f: &MacFacts) -> Option<RegionalSettings> {
    let locale = choose_locale(f.apple_locale.as_deref(), &f.apple_languages)?;
    let mut profiles = Vec::new();
    let mut labels = Vec::new();
    for s in &f.input_sources {
        let (profile, label) = mac_source_profile(s);
        match (profile, label) {
            (Some(p), Some(l)) => {
                if !profiles.contains(&p) {
                    labels.push(l);
                }
                push_unique(&mut profiles, p);
            }
            (None, Some(l)) => labels.push(format!("{l} (no Windows equivalent)")),
            _ => {}
        }
    }
    Some(finish("This Mac", locale, f.apple_locale.as_deref(), profiles, labels, f.time_zone.as_deref()))
}

pub fn regional_from_linux_facts(f: &LinuxFacts) -> Option<RegionalSettings> {
    let primary = f.locale.as_deref().filter(|l| parse_locale(l).is_some());
    let locale = choose_locale(primary, &[])?;
    let mut profiles = Vec::new();
    let mut labels = Vec::new();
    for (layout, variant) in &f.xkb_layouts {
        let label = if variant.is_empty() { layout.clone() } else { format!("{layout}({variant})") };
        match input_profile_for_xkb(layout, variant) {
            Some(p) => {
                if !profiles.contains(&p) {
                    labels.push(label);
                }
                push_unique(&mut profiles, p);
            }
            None => labels.push(format!("{label} (no Windows equivalent)")),
        }
    }
    let shown = primary.map(|l| l.split(['.', '@']).next().unwrap_or(l));
    Some(finish("This computer", locale, shown, profiles, labels, f.time_zone.as_deref()))
}

pub fn iana_from_localtime_target(target: &str) -> Option<String> {
    let (_, name) = target.split_once("zoneinfo/")?;
    let name = name.trim_start_matches("posix/").trim_start_matches("right/");
    let ok = !name.is_empty()
        && !name.starts_with('/')
        && !name.split('/').any(|c| c.is_empty() || c == "." || c == "..")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "/_-+".contains(c));
    ok.then(|| name.to_string())
}

fn split_layouts(layouts: &str, variants: &str) -> Vec<(String, String)> {
    let vars: Vec<&str> = variants.split(',').map(str::trim).collect();
    layouts
        .split(',')
        .map(str::trim)
        .enumerate()
        .filter(|(_, l)| !l.is_empty())
        .map(|(i, l)| (l.to_string(), vars.get(i).copied().unwrap_or("").to_string()))
        .collect()
}

pub fn parse_localectl_status(text: &str) -> (Option<String>, Vec<(String, String)>) {
    let mut locale = None;
    let mut layouts = "";
    let mut variants = "";
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        match key.trim() {
            "System Locale" => {
                for kv in value.split_whitespace() {
                    if let Some(v) = kv.strip_prefix("LANG=") {
                        locale = Some(v.to_string());
                    }
                }
            }
            "X11 Layout" => layouts = value,
            "X11 Variant" => variants = value,
            _ => {}
        }
    }
    (locale, split_layouts(layouts, variants))
}

pub fn parse_shell_assignments<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().rev().find_map(|line| {
        let line = line.trim();
        let rest = line.strip_prefix("export ").unwrap_or(line);
        let (k, v) = rest.split_once('=')?;
        (k.trim() == key).then(|| v.trim().trim_matches('"').trim_matches('\''))
    })
}

pub fn parse_default_keyboard(text: &str) -> Vec<(String, String)> {
    let layouts = parse_shell_assignments(text, "XKBLAYOUT").unwrap_or("");
    let variants = parse_shell_assignments(text, "XKBVARIANT").unwrap_or("");
    split_layouts(layouts, variants)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn localtime_zone() -> Option<String> {
    let target = std::fs::read_link("/etc/localtime").ok()?;
    iana_from_localtime_target(&target.to_string_lossy())
}

#[cfg(target_os = "linux")]
fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(target_os = "macos")]
fn defaults_export(domain: &str) -> Option<plist::Dictionary> {
    let out = std::process::Command::new("/usr/bin/defaults")
        .args(["export", domain, "-"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    plist::Value::from_reader(std::io::Cursor::new(out.stdout)).ok()?.into_dictionary()
}

#[cfg(target_os = "macos")]
fn mac_input_sources(list: Option<&plist::Value>) -> Vec<MacInputSource> {
    let Some(items) = list.and_then(plist::Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(plist::Value::as_dictionary)
        .map(|d| {
            let s = |k: &str| d.get(k).and_then(plist::Value::as_string).map(str::to_string);
            MacInputSource {
                kind: s("InputSourceKind").unwrap_or_default(),
                layout_name: s("KeyboardLayout Name"),
                bundle_id: s("Bundle ID"),
                input_mode: s("Input Mode"),
            }
        })
        .collect()
}

#[cfg(target_os = "macos")]
pub fn mac_facts() -> Option<MacFacts> {
    let global = defaults_export("-g")?;
    let apple_locale = global.get("AppleLocale").and_then(plist::Value::as_string).map(str::to_string);
    let apple_languages = global
        .get("AppleLanguages")
        .and_then(plist::Value::as_array)
        .map(|a| a.iter().filter_map(plist::Value::as_string).map(str::to_string).collect())
        .unwrap_or_default();
    let toolbox = defaults_export("com.apple.HIToolbox").unwrap_or_default();
    let mut input_sources = mac_input_sources(toolbox.get("AppleEnabledInputSources"));
    if !input_sources.iter().any(|s| mac_source_profile(s).1.is_some()) {
        input_sources = mac_input_sources(toolbox.get("AppleSelectedInputSources"));
    }
    if !input_sources.iter().any(|s| mac_source_profile(s).1.is_some())
        && let Some(id) = toolbox.get("AppleCurrentKeyboardLayoutInputSourceID").and_then(plist::Value::as_string)
    {
        input_sources = vec![MacInputSource {
            kind: "Keyboard Layout".to_string(),
            layout_name: Some(id.to_string()),
            ..Default::default()
        }];
    }
    Some(MacFacts { apple_locale, apple_languages, input_sources, time_zone: localtime_zone() })
}

#[cfg(target_os = "linux")]
pub fn linux_facts() -> LinuxFacts {
    let env_locale =
        ["LC_ALL", "LANG", "LC_CTYPE"].iter().filter_map(|k| std::env::var(k).ok()).find(|v| parse_locale(v).is_some());
    let (ctl_locale, ctl_layouts) =
        command_output("localectl", &["status"]).map(|t| parse_localectl_status(&t)).unwrap_or_default();
    let file_locale = ["/etc/default/locale", "/etc/locale.conf"]
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
        .find_map(|t| parse_shell_assignments(&t, "LANG").map(str::to_string));
    let locale = env_locale.or(ctl_locale.filter(|l| parse_locale(l).is_some())).or(file_locale);
    let xkb_layouts = if ctl_layouts.is_empty() {
        std::fs::read_to_string("/etc/default/keyboard").map(|t| parse_default_keyboard(&t)).unwrap_or_default()
    } else {
        ctl_layouts
    };
    let time_zone = localtime_zone()
        .or_else(|| {
            std::fs::read_to_string("/etc/timezone")
                .ok()
                .and_then(|t| iana_from_localtime_target(&format!("zoneinfo/{}", t.trim())))
        })
        .or_else(|| {
            command_output("timedatectl", &["show", "-p", "Timezone", "--value"])
                .and_then(|t| iana_from_localtime_target(&format!("zoneinfo/{}", t.trim())))
        });
    LinuxFacts { locale, xkb_layouts, time_zone }
}

#[cfg(target_os = "macos")]
pub fn regional_from_this_user() -> Option<RegionalSettings> {
    mac_facts().and_then(|f| regional_from_mac_facts(&f))
}

#[cfg(target_os = "linux")]
pub fn regional_from_this_user() -> Option<RegionalSettings> {
    regional_from_linux_facts(&linux_facts())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub fn regional_from_this_user() -> Option<RegionalSettings> {
    None
}
