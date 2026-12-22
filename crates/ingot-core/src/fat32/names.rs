use std::collections::{HashMap, HashSet};

pub(super) type ShortName = [u8; 11];

pub(super) const CASE_LOWER_BASE: u8 = 0x08;
pub(super) const CASE_LOWER_EXT: u8 = 0x10;
pub(super) const MAX_LFN_UNITS: usize = 255;

const SHORT_SPECIALS: &[u8] = b"!#$%&'()-@^_`{}~";
const FORBIDDEN: &[char] = &['"', '*', '/', ':', '<', '>', '?', '\\', '|'];
const DEVICES: &[&str] = &["CON", "PRN", "AUX", "NUL"];

fn short_char(b: u8) -> bool {
    b.is_ascii_uppercase() || b.is_ascii_digit() || SHORT_SPECIALS.contains(&b)
}

pub(super) fn check(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("empty name".into());
    }
    if name == "." || name == ".." {
        return Err(format!("\"{name}\" is not a valid file name"));
    }
    if let Some(c) = name.chars().find(|c| (*c as u32) < 0x20 || *c == '\u{7f}' || FORBIDDEN.contains(c)) {
        return Err(format!("the character {c:?} is not allowed on FAT32"));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("names cannot end with a dot or a space on FAT32".into());
    }
    if name.encode_utf16().count() > MAX_LFN_UNITS {
        return Err(format!("the name is longer than {MAX_LFN_UNITS} UTF-16 characters"));
    }
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = DEVICES.contains(&stem.as_str())
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit()
            && stem.as_bytes()[3] != b'0');
    if reserved {
        return Err(format!("\"{stem}\" is a reserved device name on Windows"));
    }
    Ok(())
}

pub(super) fn fold(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        let mut up = c.to_uppercase();
        match (up.next(), up.next()) {
            (Some(u), None) => out.push(u),
            _ => out.push(c),
        }
    }
    out
}

pub(super) enum Kind {
    Plain { short: ShortName, case: u8 },
    Mixed { short: ShortName },
    Long,
}

fn pack(base: &[u8], ext: &[u8]) -> ShortName {
    let mut s = [b' '; 11];
    for (i, b) in base.iter().enumerate() {
        s[i] = b.to_ascii_uppercase();
    }
    for (i, b) in ext.iter().enumerate() {
        s[8 + i] = b.to_ascii_uppercase();
    }
    s
}

pub(super) fn classify(name: &str) -> Kind {
    if !name.is_ascii() {
        return Kind::Long;
    }
    let (base, ext) = match name.find('.') {
        Some(i) => (&name.as_bytes()[..i], &name.as_bytes()[i + 1..]),
        None => (name.as_bytes(), &b""[..]),
    };
    if base.is_empty() || base.len() > 8 || ext.len() > 3 || ext.contains(&b'.') {
        return Kind::Long;
    }
    if !base.iter().chain(ext).all(|b| short_char(b.to_ascii_uppercase())) {
        return Kind::Long;
    }
    let lower = |s: &[u8]| s.iter().any(u8::is_ascii_lowercase);
    let upper = |s: &[u8]| s.iter().any(u8::is_ascii_uppercase);
    let short = pack(base, ext);
    if (lower(base) && upper(base)) || (lower(ext) && upper(ext)) {
        return Kind::Mixed { short };
    }
    let mut case = 0;
    if lower(base) {
        case |= CASE_LOWER_BASE;
    }
    if lower(ext) {
        case |= CASE_LOWER_EXT;
    }
    Kind::Plain { short, case }
}

fn basis_part(s: &str, max: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(max);
    for c in s.chars() {
        if out.len() == max {
            break;
        }
        if c == ' ' || c == '.' {
            continue;
        }
        let b = if c.is_ascii() { (c as u8).to_ascii_uppercase() } else { b'_' };
        out.push(if short_char(b) { b } else { b'_' });
    }
    out
}

#[derive(Default)]
pub(super) struct Aliases {
    used: HashSet<ShortName>,
    next: HashMap<(Vec<u8>, Vec<u8>), u32>,
}

impl Aliases {
    pub(super) fn reserve(&mut self, short: ShortName) -> bool {
        self.used.insert(short)
    }

    pub(super) fn alias(&mut self, name: &str) -> Option<ShortName> {
        let trimmed = name.trim_start_matches('.');
        let (b, e) = match trimmed.rfind('.') {
            Some(i) => (&trimmed[..i], &trimmed[i + 1..]),
            None => (trimmed, ""),
        };
        let mut base = basis_part(b, 8);
        if base.is_empty() {
            base.push(b'_');
        }
        let ext = basis_part(e, 3);
        let key = (base.clone(), ext.clone());
        let mut n = self.next.get(&key).copied().unwrap_or(1);
        while n <= 999_999 {
            let tail = format!("~{n}");
            let keep = base.len().min(8 - tail.len());
            let mut b = base[..keep].to_vec();
            b.extend_from_slice(tail.as_bytes());
            let short = pack(&b, &ext);
            n += 1;
            if self.used.insert(short) {
                self.next.insert(key, n);
                return Some(short);
            }
        }
        None
    }
}

pub(super) fn checksum(short: &ShortName) -> u8 {
    short.iter().fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
}

const LFN_SLOTS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];

pub(super) fn lfn_count(name: &str) -> usize {
    name.encode_utf16().count().div_ceil(13)
}

pub(super) fn push_lfn(out: &mut Vec<u8>, name: &str, short: &ShortName) {
    let units: Vec<u16> = name.encode_utf16().collect();
    let count = units.len().div_ceil(13);
    let sum = checksum(short);
    for k in (1..=count).rev() {
        let mut e = [0u8; 32];
        e[0] = k as u8 | if k == count { 0x40 } else { 0 };
        e[11] = 0x0f;
        e[13] = sum;
        for (j, &slot) in LFN_SLOTS.iter().enumerate() {
            let i = (k - 1) * 13 + j;
            let v: u16 = match i.cmp(&units.len()) {
                std::cmp::Ordering::Less => units[i],
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 0xffff,
            };
            e[slot..slot + 2].copy_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&e);
    }
}

pub(super) fn volume_label(raw: &str) -> Option<ShortName> {
    let mut out = Vec::with_capacity(11);
    for c in raw.trim().chars() {
        if out.len() == 11 {
            break;
        }
        let b = if c.is_ascii() { (c as u8).to_ascii_uppercase() } else { b'_' };
        out.push(if short_char(b) || b == b' ' { b } else { b'_' });
    }
    while out.last() == Some(&b' ') {
        out.pop();
    }
    if out.is_empty() {
        return None;
    }
    let mut label = [b' '; 11];
    label[..out.len()].copy_from_slice(&out);
    Some(label)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: &ShortName) -> String {
        String::from_utf8(x.to_vec()).unwrap()
    }

    #[test]
    fn classify_names() {
        assert!(matches!(classify("README.TXT"), Kind::Plain { case: 0, .. }));
        match classify("readme.txt") {
            Kind::Plain { short, case } => {
                assert_eq!(s(&short), "README  TXT");
                assert_eq!(case, CASE_LOWER_BASE | CASE_LOWER_EXT);
            }
            _ => panic!(),
        }
        assert!(matches!(classify("README.md"), Kind::Plain { case: CASE_LOWER_EXT, .. }));
        assert!(matches!(classify("boot.EFI"), Kind::Plain { case: CASE_LOWER_BASE, .. }));
        assert!(matches!(classify("Readme.txt"), Kind::Mixed { .. }));
        assert!(matches!(classify("a.Txt"), Kind::Mixed { .. }));
        for long in ["readme1234.txt", "a.text", "a b.txt", "a+b", ".hidden", "a.b.c", "ü.txt", "x[1]"] {
            assert!(matches!(classify(long), Kind::Long), "{long}");
        }
    }

    #[test]
    fn aliases_follow_windows_pattern() {
        let mut a = Aliases::default();
        assert_eq!(s(&a.alias("Long File Name.txt").unwrap()), "LONGFI~1TXT");
        assert_eq!(s(&a.alias("longfilename.txt").unwrap()), "LONGFI~2TXT");
        assert!(a.reserve(*b"LONGFI~3TXT"));
        assert_eq!(s(&a.alias("LongFileName3.txt").unwrap()), "LONGFI~4TXT");
        assert_eq!(s(&a.alias(".bashrc").unwrap()), "BASHRC~1   ");
        assert_eq!(s(&a.alias("a+b=c.tar.gz").unwrap()), "A_B_CT~1GZ ");
        assert_eq!(s(&a.alias("Привіт ü.txt").unwrap()), "______~1TXT");
        for _ in 5..=9 {
            a.alias("Long File Name.txt").unwrap();
        }
        assert_eq!(s(&a.alias("Long File Name.txt").unwrap()), "LONGF~10TXT");
    }

    #[test]
    fn lfn_layout_and_checksum() {
        let short = *b"LONGFI~1TXT";
        let mut out = Vec::new();
        push_lfn(&mut out, "Long File Name.txt", &short);
        assert_eq!(out.len(), 64);
        assert_eq!(out[0], 0x42);
        assert_eq!(out[32], 0x01);
        assert_eq!(out[11], 0x0f);
        assert_eq!(out[13], checksum(&short));
        assert_eq!(&out[32 + 1..32 + 3], &[b'L', 0]);
        assert_eq!(&out[1..3], &[b'e', 0]);
        assert_eq!(&out[3..5], &[b'.', 0]);
        assert_eq!(&out[9..11], &[b't', 0]);
        assert_eq!(&out[14..16], &[0, 0]);
        assert_eq!(&out[16..18], &[0xff, 0xff]);
        assert_eq!(&out[30..32], &[0xff, 0xff]);
        assert_eq!(checksum(b"README  TXT"), 0x73);
    }

    #[test]
    fn rejected_names() {
        for bad in ["", ".", "..", "a/b", "a:b", "a?", "tab\there", "dot.", "space ", "CON", "con.txt", "LPT1.log"] {
            assert!(check(bad).is_err(), "{bad:?}");
        }
        for good in ["COM0", "console.txt", "Привіт ü.txt", " lead", "a.b.c", "LPT"] {
            assert!(check(good).is_ok(), "{good:?}");
        }
        assert!(check(&"x".repeat(255)).is_ok());
        assert!(check(&"x".repeat(256)).is_err());
    }

    #[test]
    fn labels() {
        assert_eq!(s(&volume_label("CCCOMA_X64FRE_EN-US_DV9").unwrap()), "CCCOMA_X64F");
        assert_eq!(s(&volume_label(" win 11 ").unwrap()), "WIN 11     ");
        assert_eq!(s(&volume_label("a.b*c").unwrap()), "A_B_C      ");
        assert!(volume_label("   ").is_none());
    }
}
