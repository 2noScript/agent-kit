#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::providers::adapters) struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Incremental UTF-8 Server-Sent Events (SSE) frame decoder.
#[derive(Default)]
pub(in crate::providers::adapters) struct SseDecoder {
    buffer: Vec<u8>,
    scan: usize,
    line_start: usize,
}

impl SseDecoder {
    pub(in crate::providers::adapters) fn push(&mut self, chunk: &[u8]) -> Vec<SseEvent> {
        self.buffer.extend_from_slice(chunk);
        let mut events = Vec::new();
        let mut frame_start = 0;
        for (offset, &byte) in self.buffer[self.scan..].iter().enumerate() {
            if byte == b'\n' {
                let end = self.scan + offset;
                let line = &self.buffer[self.line_start..end];
                if line.is_empty() || line == b"\r" {
                    if let Some(event) = parse_block(&String::from_utf8_lossy(
                        &self.buffer[frame_start..self.line_start],
                    )) {
                        events.push(event);
                    }
                    frame_start = end + 1;
                }
                self.line_start = end + 1;
            }
        }
        self.buffer.drain(..frame_start);
        self.line_start -= frame_start;
        self.scan = self.buffer.len();
        events
    }

    pub(super) fn finish(&mut self) -> Vec<SseEvent> {
        let rem = std::mem::take(self);
        parse_block(&String::from_utf8_lossy(&rem.buffer))
            .into_iter()
            .collect()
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

    #[test]
    fn decodes_utf8_and_crlf_split_across_transport_chunks() {
        let mut decoder = SseDecoder::default();
        assert!(decoder.push(b"data: ch\xc3").is_empty());
        assert!(decoder.push(b"\xa0o\r\n\r").is_empty());
        let frames = decoder.push(b"\ndata: next\n\n");
        assert_eq!(frames[0].data, "chào");
        assert_eq!(frames[1].data, "next");
    }
}
