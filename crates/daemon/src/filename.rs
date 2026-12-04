//! Choosing safe, unique filenames.

use std::collections::HashSet;
use std::path::Path;

const MAX_BYTES: usize = 255;
/// Room for " (999)" and ".part" within the 255-byte limit.
const RESERVE: usize = 12;

/// Removes path separators, `..`, control characters and leading dots, and
/// limits the length. `None` if nothing usable is left.
pub fn sanitize(name: &str) -> Option<String> {
    let mut s: String = name
        .chars()
        .map(|c| if c == '/' || c == '\\' { '_' } else { c })
        .filter(|c| !c.is_control())
        .collect();
    while s.contains("..") {
        s = s.replace("..", ".");
    }
    let s = s.trim().trim_start_matches('.').trim();
    if s.is_empty() {
        return None;
    }
    Some(truncate(s, MAX_BYTES - RESERVE))
}

/// Cuts to at most `max` bytes on a char boundary, keeping the extension
/// when it's short.
fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_owned();
    }
    let (stem, ext) = match s.rfind('.') {
        Some(i) if s.len() - i <= 16 && i > 0 => (&s[..i], &s[i..]),
        _ => (s, ""),
    };
    let mut end = max - ext.len();
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", &stem[..end], ext)
}

/// The filename from a `Content-Disposition` header, preferring `filename*`.
pub fn from_content_disposition(value: &str) -> Option<String> {
    let mut plain = None;
    let mut extended = None;
    for part in split_params(value) {
        let Some((k, v)) = part.split_once('=') else { continue };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        if k == "filename*" {
            // RFC 5987: charset'lang'percent-encoded
            let mut it = v.splitn(3, '\'');
            if let (Some(charset), Some(_), Some(enc)) = (it.next(), it.next(), it.next())
                && charset.eq_ignore_ascii_case("utf-8")
            {
                extended = percent_decode(enc);
            }
        } else if k == "filename" {
            plain = Some(unquote(v));
        }
    }
    extended.or(plain).and_then(|n| sanitize(&n))
}

fn split_params(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for c in value.chars() {
        if escaped {
            cur.push(c);
            escaped = false;
            continue;
        }
        match c {
            '\\' if quoted => {
                cur.push(c);
                escaped = true;
            }
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
            ';' if !quoted => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    parts.push(cur);
    parts
}

fn unquote(v: &str) -> String {
    match v.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
        Some(inner) => {
            let mut out = String::new();
            let mut chars = inner.chars();
            while let Some(c) = chars.next() {
                if c == '\\' {
                    if let Some(n) = chars.next() {
                        out.push(n);
                    }
                } else {
                    out.push(c);
                }
            }
            out
        }
        None => v.to_owned(),
    }
}

fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The last path segment of a URL, decoded.
pub fn from_url(url: &url::Url) -> Option<String> {
    let seg = url.path_segments()?.rev().find(|s| !s.is_empty())?;
    sanitize(&percent_decode(seg).unwrap_or_else(|| seg.to_owned()))
}

/// `name`, or `name (1)`, `name (2)`, … : the first that exists neither as a
/// file nor as a `.part` in `dir`, and isn't reserved by another download.
pub fn unique(dir: &Path, name: &str, reserved: &HashSet<String>) -> String {
    let (stem, ext) = split_ext(name);
    let taken = |n: &str| reserved.contains(n) || dir.join(n).exists() || dir.join(format!("{n}.part")).exists();
    if !taken(name) {
        return name.to_owned();
    }
    (1..)
        .map(|i| format!("{stem} ({i}){ext}"))
        .find(|n| !taken(n))
        .expect("some suffix is free")
}

/// Splits `a.tar.gz` into `a` and `.tar.gz`, `a.zip` into `a` and `.zip`.
fn split_ext(name: &str) -> (&str, &str) {
    let lower = name.to_ascii_lowercase();
    for double in [".tar.gz", ".tar.xz", ".tar.bz2", ".tar.zst"] {
        if lower.ends_with(double) && name.len() > double.len() {
            let i = name.len() - double.len();
            return (&name[..i], &name[i..]);
        }
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes() {
        assert_eq!(sanitize("a.zip").unwrap(), "a.zip");
        assert_eq!(sanitize("../../etc/passwd").unwrap(), "_._etc_passwd");
        assert_eq!(sanitize(".hidden").unwrap(), "hidden");
        assert_eq!(sanitize("a\u{0}b\nc").unwrap(), "abc");
        assert_eq!(sanitize("dir\\file").unwrap(), "dir_file");
        assert!(sanitize("..").is_none());
        assert!(sanitize("  ").is_none());
        let long = format!("{}.part1.rar", "é".repeat(200));
        let s = sanitize(&long).unwrap();
        assert!(s.len() <= 255 - RESERVE && s.ends_with(".rar"), "{s}");
    }

    #[test]
    fn content_disposition() {
        assert_eq!(from_content_disposition("attachment; filename=\"a b.zip\"").unwrap(), "a b.zip");
        assert_eq!(from_content_disposition("attachment; filename=plain.bin").unwrap(), "plain.bin");
        assert_eq!(
            from_content_disposition("attachment; filename=\"x.zip\"; filename*=UTF-8''%ED%95%9C.zip").unwrap(),
            "한.zip"
        );
        assert_eq!(from_content_disposition("attachment; filename=\"a;b.zip\"").unwrap(), "a;b.zip");
        assert_eq!(from_content_disposition("attachment; filename=\"../x\"").unwrap(), "_x");
        assert!(from_content_disposition("inline").is_none());
    }

    #[test]
    fn from_urls() {
        let u = url::Url::parse("https://e.com/files/My%20File.zip?x=1").unwrap();
        assert_eq!(from_url(&u).unwrap(), "My File.zip");
        let u = url::Url::parse("https://e.com/").unwrap();
        assert!(from_url(&u).is_none());
        let u = url::Url::parse("https://e.com/a/%2e%2e%2fetc").unwrap();
        // The URL parser drops the encoded `..` segment itself.
        assert_eq!(from_url(&u).unwrap(), "_etc");
    }

    #[test]
    fn unique_names() {
        let dir = tempfile::tempdir().unwrap();
        let mut reserved = HashSet::new();
        assert_eq!(unique(dir.path(), "a.tar.gz", &reserved), "a.tar.gz");
        std::fs::write(dir.path().join("a.tar.gz"), "").unwrap();
        assert_eq!(unique(dir.path(), "a.tar.gz", &reserved), "a (1).tar.gz");
        std::fs::write(dir.path().join("a (1).tar.gz.part"), "").unwrap();
        reserved.insert("a (2).tar.gz".to_owned());
        assert_eq!(unique(dir.path(), "a.tar.gz", &reserved), "a (3).tar.gz");
        assert_eq!(unique(dir.path(), "noext", &reserved), "noext");
    }
}
