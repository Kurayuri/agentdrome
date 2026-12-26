//! JSON and SSE framing only. Ignore a malformed event without carrying its
//! partial counters forward. Never change the bytes sent to the application.
use super::Meter;
use serde_json::Value;

pub(super) const LIMIT: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Frames {
    buffer: Vec<u8>,
    event: Vec<u8>,
    overflow: bool,
}

impl Meter {
    fn end_event(&mut self) {
        if !self.terminal() {
            if self.frames.overflow {
                self.sample = None;
            } else if self.frames.event.trim_ascii() == b"[DONE]" {
                self.outcome = Some("success");
            } else if !self.frames.event.is_empty() {
                if let Ok(event) = serde_json::from_slice::<Value>(&self.frames.event) {
                    self.observe(&event);
                } else {
                    self.sample = None;
                }
            }
        }
        self.frames.overflow = false;
        self.frames.event.clear();
    }

    fn line(&mut self) {
        let frames = &mut self.frames;
        let line = frames.buffer.strip_suffix(b"\r").unwrap_or(&frames.buffer);
        if line.is_empty() {
            self.end_event();
        } else if let Some(data) = line.strip_prefix(b"data:") {
            if frames.event.len() + data.len() >= LIMIT {
                frames.overflow = true;
            } else if !frames.overflow {
                frames
                    .event
                    .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
                frames.event.push(b'\n');
            }
        }
        self.frames.buffer.clear();
    }

    pub fn append(&mut self, bytes: &[u8], stream: bool) {
        if !stream {
            if self.frames.buffer.len() + bytes.len() > LIMIT {
                self.frames.overflow = true;
            } else if !self.frames.overflow {
                self.frames.buffer.extend_from_slice(bytes);
            }
            return;
        }
        for fragment in bytes.split_inclusive(|b| *b == b'\n') {
            let data = fragment.strip_suffix(b"\n").unwrap_or(fragment);
            if self.frames.buffer.len() + data.len() > LIMIT {
                self.frames.overflow = true;
                // Distinguish an oversized nonempty line from a delimiter.
                self.frames.buffer.clear();
                self.frames.buffer.push(b'!');
            } else {
                self.frames.buffer.extend_from_slice(data);
            }
            if data.len() != fragment.len() {
                self.line();
            }
        }
    }

    pub(super) fn finish_frames(&mut self, stream: bool) {
        if stream {
            if !self.frames.buffer.is_empty() {
                self.line();
            }
            self.end_event();
        } else if !self.frames.overflow {
            if let Ok(body) = serde_json::from_slice::<Value>(&self.frames.buffer) {
                if let Some(items) = body.as_array().filter(|_| self.gemini) {
                    for item in items {
                        self.observe(item);
                    }
                } else {
                    self.observe(&body);
                }
            }
            self.first_token_ms = None;
        }
    }
}
