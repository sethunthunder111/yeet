//! Names that arrive over the network are never used as they are.

use std::path::{Path, PathBuf};

const RESERVED: &[&str] = &["con", "prn", "aux", "nul", "conin$", "conout$", "clock$"];

fn reserved(stem: &str) -> bool {
    let s = stem.trim_end().to_lowercase();
    if RESERVED.contains(&s.as_str()) {
        return true;
    }
    let mut c = s.chars();
    let head: String = c.by_ref().take(3).collect();
    let rest: String = c.collect();
    (head == "com" || head == "lpt") && matches!(rest.as_str(), "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³")
}

/// Make one path component safe on both Windows and Android.
pub fn clean_name(raw: &str) -> Option<String> {
    let mut s: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            // Direction overrides can make "gpj.exe" read as "exe.jpg".
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}' => '_',
            c => c,
        })
        .collect();
    while s.ends_with(['.', ' ']) {
        s.pop();
    }
    let s = s.trim_start().to_string();
    if s.is_empty() {
        return None;
    }
    let stem = s.split('.').next().unwrap_or("");
    let s = if reserved(stem) { format!("_{s}") } else { s };
    Some(shorten(&s, 180))
}

/// Cut a long name but keep its extension.
fn shorten(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.into();
    }
    let ext = match s.rfind('.') {
        Some(i) if i > 0 && s.len() - i <= 16 => &s[i..],
        _ => "",
    };
    let mut end = max - ext.len();
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", &s[..end], ext)
}

/// Clean a relative path from the other side. None means: refuse it.
pub fn clean(raw: &str) -> Option<Vec<String>> {
    if raw.is_empty() || raw.len() > 4096 || raw.starts_with('/') || raw.contains('\0') {
        return None;
    }
    let parts: Vec<&str> = raw.split('/').collect();
    if parts.len() > 32 || parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..") {
        return None;
    }
    parts.into_iter().map(clean_name).collect()
}

/// "photo.jpg" becomes "photo (2).jpg" when the first is taken.
pub fn free_name(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if p.symlink_metadata().is_err() {
        return p;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (2u32..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| p.symlink_metadata().is_err()).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_escapes() {
        for bad in ["", "/etc/passwd", "../x", "a/../../x", "a//b", "a/./b", "..", ".", "a/..", "x\0y", " ", "a/ /b", "..."] {
            assert!(clean(bad).is_none(), "{bad:?} got through");
        }
        assert!(clean(&vec!["a"; 40].join("/")).is_none());
    }

    #[test]
    fn defuses_windows_names() {
        assert_eq!(clean(r"..\..\evil.exe").unwrap(), vec![".._.._evil.exe"]);
        assert_eq!(clean(r"C:\x").unwrap(), vec!["C__x"]);
        assert_eq!(clean("a.txt:hidden").unwrap(), vec!["a.txt_hidden"]);
        assert_eq!(clean("CON").unwrap(), vec!["_CON"]);
        assert_eq!(clean("nul.txt").unwrap(), vec!["_nul.txt"]);
        assert_eq!(clean("com1.log").unwrap(), vec!["_com1.log"]);
        assert_eq!(clean("trailing. . ").unwrap(), vec!["trailing"]);
        assert_eq!(clean("a\u{202e}gpj.exe").unwrap(), vec!["a_gpj.exe"]);
    }

    #[test]
    fn keeps_normal_names() {
        assert_eq!(clean("Trip/Day 1/IMG_001.jpg").unwrap(), vec!["Trip", "Day 1", "IMG_001.jpg"]);
        assert_eq!(clean("සිංහල.pdf").unwrap(), vec!["සිංහල.pdf"]);
        let long = clean(&format!("{}.mp4", "අ".repeat(300))).unwrap();
        assert!(long[0].len() <= 180 && long[0].ends_with(".mp4"));
    }
}
