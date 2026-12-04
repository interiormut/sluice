//! Host handlers: turn a pasted link into the file's real URL.

use reqwest::StatusCode;
use sluice_proto::Host;
use url::Url;

use crate::engine::TaskError;
use crate::filename;
use crate::net::Net;

const FF_HOST: &str = "fuckingfast.co";
const FF_BROKEN: &str = "the fuckingfast handler doesn't understand this page any more";
/// Sent by the fuckingfast handler, which needs browser-like requests.
pub const BROWSER_UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

/// The first handler that claims the URL.
pub fn claim(url: &Url) -> Host {
    let is_ff = url.scheme() == "https"
        && url.host_str().is_some_and(|h| h.eq_ignore_ascii_case(FF_HOST))
        && url.path().len() > 1;
    if is_ff { Host::Fuckingfast } else { Host::Direct }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub url: String,
    pub filename: Option<String>,
}

pub fn needs_resolve(host: Host) -> bool {
    host != Host::Direct
}

pub async fn resolve(net: &Net, host: Host, url: &str) -> Result<Resolved, TaskError> {
    match host {
        Host::Direct => Ok(Resolved { url: url.to_owned(), filename: None }),
        Host::Fuckingfast => fuckingfast(net, url).await,
    }
}

/// Page → filename from the first `span.text-xl`; then
/// `POST /f<path>/go` → file URL in `Hx-Redirect`.
async fn fuckingfast(net: &Net, page: &str) -> Result<Resolved, TaskError> {
    let page_url = Url::parse(page).map_err(|e| TaskError::Fatal(format!("invalid URL: {e}")))?;
    let resp = net
        .client
        .get(page_url.clone())
        .header("User-Agent", BROWSER_UA)
        .header("Accept", "text/html,application/xhtml+xml")
        .send()
        .await
        .map_err(TaskError::from_reqwest)?;
    let status = resp.status();
    if !status.is_success() {
        return Err(TaskError::from_status(status, false));
    }
    let html = resp.text().await.map_err(TaskError::from_reqwest)?;
    let name = first_text_xl_span(&html).ok_or_else(|| TaskError::Fatal(FF_BROKEN.into()))?;
    let filename = filename::sanitize(&name);

    let mut go = page_url.clone();
    go.set_path(&format!("/f{}/go", page_url.path()));
    go.set_query(None);
    go.set_fragment(None);
    let origin = format!("https://{FF_HOST}");
    let resp = net
        .client
        .post(go)
        .header("User-Agent", BROWSER_UA)
        .header("Origin", &origin)
        .header("Referer", page_url.as_str())
        .header("HX-Request", "true")
        .send()
        .await
        .map_err(TaskError::from_reqwest)?;
    let status = resp.status();
    let redirect = resp.headers().get("hx-redirect").and_then(|v| v.to_str().ok()).map(str::to_owned);
    match redirect {
        Some(target) => {
            let file_url = page_url.join(&target).map_err(|_| TaskError::Fatal(FF_BROKEN.into()))?;
            Ok(Resolved { url: file_url.to_string(), filename })
        }
        None if status.is_success() => Err(TaskError::Fatal(FF_BROKEN.into())),
        None => Err(TaskError::from_status(status, false)),
    }
}

/// Inner text of the first `<span>` whose class list includes `text-xl`.
pub fn first_text_xl_span(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find("<span") {
        let start = from + i;
        let tag_end = start + lower[start..].find('>')?;
        let tag = &html[start..tag_end];
        from = tag_end;
        if !class_has(tag, "text-xl") {
            continue;
        }
        let close = tag_end + lower[tag_end..].find("</span")?;
        let text = strip_tags(&html[tag_end + 1..close]);
        let text = decode_entities(text.trim());
        return (!text.is_empty()).then_some(text);
    }
    None
}

fn class_has(tag: &str, class: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    let Some(i) = lower.find("class=") else { return false };
    let rest = &tag[i + 6..];
    let value = match rest.chars().next() {
        Some(q @ ('"' | '\'')) => rest[1..].split(q).next().unwrap_or(""),
        _ => rest.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or(""),
    };
    value.split_whitespace().any(|c| c == class)
}

fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest[..rest.len().min(12)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Status codes that mean a resolved link has probably expired.
pub fn looks_expired(status: StatusCode) -> bool {
    matches!(status.as_u16(), 403 | 404 | 410)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims() {
        let c = |s: &str| claim(&Url::parse(s).unwrap());
        assert_eq!(c("https://fuckingfast.co/abc123#file.rar"), Host::Fuckingfast);
        assert_eq!(c("https://FUCKINGFAST.CO/abc"), Host::Fuckingfast);
        assert_eq!(c("https://fuckingfast.co/"), Host::Direct);
        assert_eq!(c("http://fuckingfast.co/abc"), Host::Direct);
        assert_eq!(c("https://fuckingfast.co.evil.com/abc"), Host::Direct);
        assert_eq!(c("https://example.com/a.zip"), Host::Direct);
    }

    #[test]
    fn span_parsing() {
        let html = r#"<html><span class="text-sm">no</span>
            <div><span class="font-bold text-xl text-white" id="x">My&amp;Game  <b>Part 1</b>.rar</span></div>
            <span class="text-xl">second</span>"#;
        assert_eq!(first_text_xl_span(html).unwrap(), "My&Game  Part 1.rar");
        assert!(first_text_xl_span(r#"<span class="text-xl2">x</span>"#).is_none());
        assert!(first_text_xl_span(r#"<span class="text-xl"></span>"#).is_none());
        assert_eq!(first_text_xl_span("<SPAN CLASS='text-xl'>&#x48;i &#33;</SPAN>").unwrap(), "Hi !");
        assert_eq!(decode_entities("a & b &bogus; &#9999999999;"), "a & b &bogus; &#9999999999;");
    }
}
