//! JSON and SSE framing only. Ignore a malformed event without carrying its
//! partial counters forward. Never change the bytes sent to the application.
use super::Meter;
use crate::protocol::Protocol;
use serde_json::Value;

pub(super) const LIMIT: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Frames {
    buffer: Vec<u8>,
    event: Vec<u8>,
    overflow: bool,
    after_cr: bool,
    pub(super) event_type: Option<&'static str>,
}

impl Meter {
    fn malformed_event(&mut self) {
        self.sample = None;
        self.anthropic = Default::default();
    }

    fn end_event(&mut self) {
        if !self.terminal() {
            if self.frames.overflow {
                self.malformed_event();
            } else if self.frames.event.trim_ascii() == b"[DONE]" {
                if self.protocol != Protocol::Anthropic {
                    self.outcome = Some("success");
                }
            } else if !self.frames.event.is_empty() {
                if let Ok(event) = serde_json::from_slice::<Value>(&self.frames.event) {
                    self.observe(&event);
                } else {
                    self.malformed_event();
                }
            }
        }
        self.frames.overflow = false;
        self.frames.event_type = None;
        self.frames.event.clear();
    }

    fn line(&mut self) {
        let frames = &mut self.frames;
        let line = &frames.buffer[..];
        if line.is_empty() {
            self.end_event();
        } else if let Some(kind) = line.strip_prefix(b"event:") {
            // Only retain protocol labels, never free-form event text.
            frames.event_type = match kind.trim_ascii() {
                b"response.completed" => Some("response.completed"),
                b"response.failed" => Some("response.failed"),
                b"response.incomplete" => Some("response.incomplete"),
                b"response.cancelled" | b"response.canceled" => Some("response.cancelled"),
                b"response.output_text.delta" => Some("response.output_text.delta"),
                b"response.function_call_arguments.delta" => {
                    Some("response.function_call_arguments.delta")
                }
                b"message_start" => Some("message_start"),
                b"content_block_start" => Some("content_block_start"),
                b"content_block_delta" => Some("content_block_delta"),
                b"message_delta" => Some("message_delta"),
                b"message_stop" => Some("message_stop"),
                b"error" => Some("error"),
                _ => None,
            };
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
        for fragment in bytes.split_inclusive(|b| matches!(b, b'\n' | b'\r')) {
            // CR itself terminates a line. Its optional LF can arrive in the
            // next transport fragment; it must not create a blank event.
            if self.frames.after_cr && fragment == b"\n" {
                self.frames.after_cr = false;
                continue;
            }
            self.frames.after_cr = fragment.ends_with(b"\r");
            let data = fragment
                .strip_suffix(b"\n")
                .or_else(|| fragment.strip_suffix(b"\r"))
                .unwrap_or(fragment);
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
                if let Some(items) = body
                    .as_array()
                    .filter(|_| self.protocol == Protocol::Gemini)
                {
                    for item in items {
                        self.observe(item);
                    }
                } else {
                    self.observe(&body);
                    // A compact response can contain output but no explicit
                    // status or usage. Empty or pending JSON is not success.
                    if self.protocol == Protocol::Responses
                        && self.outcome.is_none()
                        && body.get("status").is_none()
                        && body.get("type").is_none()
                        && body["output"].is_array()
                    {
                        self.outcome = Some("success");
                    }
                }
            }
            self.first_token_ms = None;
        }
    }
}
