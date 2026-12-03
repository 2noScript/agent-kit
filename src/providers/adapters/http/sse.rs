#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Incremental UTF-8 Server-Sent Events (SSE) frame decoder.
#[derive(Default)]
pub(super) struct SseDecoder {
    buffer: String,
}

impl SseDecoder {
    pub(super) fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        let text = String::from_utf8_lossy(chunk).replace("\r\n", "\n");
        self.buffer.push_str(&text);
        let mut events = Vec::new();
        while let Some(sep) = self.buffer.find("\n\n") {
            let raw_block = self.buffer[..sep].to_string();
            self.buffer.drain(..sep + 2);
            if let Some(ev) = parse_block(&raw_block) {
                events.push(ev);
            }
        }
        events
    }

    pub(super) fn finish(&mut self) -> Vec<SseEvent> {
        let rem = std::mem::take(&mut self.buffer);
        parse_block(&rem).into_iter().collect()
    }
}

fn parse_block(block: &str) -> Option<SseEvent> {
    let mut event_name: Option<String> = None;
    let mut data_lines: Vec<&str> = Vec::new();

    for line in block.lines() {
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("event:") {
            event_name = Some(rest.trim().to_string());
        } else if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
        }
    }

    if data_lines.is_empty() {
        return None;
    }
    Some(SseEvent {
        event: event_name,
        data: data_lines.join("\n"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_chunked_and_crlf_sse_events() {
        let mut dec = SseDecoder::default();
        let part1 = dec.push(b"event: content_block_delta\r\ndata: {\"type\":");
        assert!(part1.is_empty());
        let part2 = dec.push(b"\"text_delta\"}\r\n\r\n: keepalive\n\ndata: [DONE]\n\n");
        assert_eq!(part2.len(), 2);
        assert_eq!(part2[0].event.as_deref(), Some("content_block_delta"));
        assert_eq!(part2[0].data, "{\"type\":\"text_delta\"}");
        assert_eq!(part2[1].event, None);
        assert_eq!(part2[1].data, "[DONE]");
    }
}
