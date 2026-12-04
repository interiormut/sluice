//! A small `text/event-stream` parser.

/// One dispatched event: name (default `message`) and data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseMessage {
    pub event: String,
    pub data: String,
}

/// Feed it bytes as they arrive; it returns complete events. Handles CRLF,
/// comments (keep-alives), lines and UTF-8 split across chunks, and
/// multi-line `data:`.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    event: String,
    data: Vec<String>,
}

impl SseParser {
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<SseMessage> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        while let Some(nl) = self.buf.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buf.drain(..=nl).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line);
            if line.is_empty() {
                if !self.data.is_empty() {
                    let event = if self.event.is_empty() { "message".to_owned() } else { std::mem::take(&mut self.event) };
                    out.push(SseMessage { event, data: self.data.join("\n") });
                }
                self.event.clear();
                self.data.clear();
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = match line.split_once(':') {
                Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
                None => (&*line, ""),
            };
            match field {
                "event" => self.event = value.to_owned(),
                "data" => self.data.push(value.to_owned()),
                _ => {} // id, retry: not needed
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_split_and_commented_stream() {
        let mut p = SseParser::default();
        let mut got = Vec::new();
        let stream = ":keep-alive\r\n\r\nevent: snapshot\r\nid: 1\r\ndata: {\"a\":\r\ndata: 1}\r\n\r\nevent: vpn\ndata: {\"s\":\"한\"}\n\n";
        // Feed one byte at a time, splitting CRLF and the UTF-8 character.
        for b in stream.as_bytes() {
            got.extend(p.feed(std::slice::from_ref(b)));
        }
        assert_eq!(
            got,
            vec![
                SseMessage { event: "snapshot".into(), data: "{\"a\":\n1}".into() },
                SseMessage { event: "vpn".into(), data: "{\"s\":\"한\"}".into() },
            ]
        );
    }

    #[test]
    fn default_event_name_and_empty_data() {
        let mut p = SseParser::default();
        assert_eq!(p.feed(b"data: x\n\nevent: e\n\n"), vec![SseMessage { event: "message".into(), data: "x".into() }]);
    }
}
