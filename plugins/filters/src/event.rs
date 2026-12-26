//! Input must contain exactly one complete event. A CRLF pair is a single
//! line boundary, including when followed by a lone CR or LF.
use crate::payload;

fn line(input: &str) -> Option<(&str, &str)> {
    let (field, tail) = input.split_at(input.find(['\r', '\n'])?);
    Some((field, tail.strip_prefix("\r\n").unwrap_or(&tail[1..])))
}

pub fn allow(bytes: &[u8]) -> bool {
    let Ok(raw) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut rest = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut data = String::new();
    let mut has_data = false;
    let mut has_event = false;
    while let Some((field, tail)) = line(rest) {
        rest = tail;
        if field.is_empty() {
            if !rest.is_empty() {
                return false;
            }
            return if has_data {
                data.trim_ascii() == "[DONE]" || payload::object(data.as_bytes())
            } else {
                // A bare separator, comments and id/retry controls may
                // carry a heartbeat. A named event needs a payload.
                !has_event
            };
        }
        if field.starts_with(':') {
            continue;
        }
        let (name, value) = field.split_once(':').unwrap_or((field, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match name {
            "data" => {
                if has_data {
                    data.push('\n');
                }
                data.push_str(value);
                has_data = true;
            }
            "event" if !value.is_empty() && !value.contains('\0') => has_event = true,
            "id" if !value.contains('\0') => {}
            "retry" if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) => {}
            _ => return false,
        }
    }
    false
}
