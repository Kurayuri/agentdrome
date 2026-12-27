//! Opposite directions use disjoint id types. Only typed, bounded envelopes
//! reach the dispatch loop. Never copy exception text from either endpoint.
use super::protocol;
use agentdrome_contracts::{Fault, MAX_FRAME, Outcome};
use serde::Deserialize;
use serde_json::{Value, json};
use std::io::{self, Write};

pub(super) const MAX_ID: u64 = 9_007_199_254_740_991;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Call {
    pub parent: String,
    pub generation: String,
    pub capability: String,
    pub input: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Details {
    code: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Failure {
    code: i32,
    message: String,
    data: Details,
}

impl Failure {
    fn check(self) -> Outcome<Fault> {
        let name = self.data.code.as_str();
        let code = match name {
            "parse_error" => -32700,
            "invalid_request" => -32600,
            "method_not_found" => -32601,
            "invalid_params" => -32602,
            "incompatible_runtime"
            | "identity_mismatch"
            | "invalid_state"
            | "stale_generation"
            | "entry_mismatch"
            | "capability_mismatch"
            | "startup_failed"
            | "invoke_failed"
            | "cleanup_failed"
            | "size_limit"
            | "busy"
            | "cancelled"
            | "timeout" => -32000,
            _ => return Err(protocol()),
        };
        if self.code != code || self.message.is_empty() {
            return Err(protocol());
        }
        Ok(Fault::new(
            format!("cordis_{name}"),
            "Cordis request failed",
        ))
    }
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Envelope {
    Result {
        jsonrpc: String,
        id: u64,
        result: Value,
    },
    Error {
        jsonrpc: String,
        id: u64,
        error: Failure,
    },
    Request {
        jsonrpc: String,
        id: String,
        method: String,
        params: Call,
    },
}

pub(super) enum Frame {
    Reply(u64, Outcome<Value>),
    Request(u64, Call),
}

pub(super) fn parse(bytes: &[u8]) -> Outcome<Frame> {
    let envelope = serde_json::from_slice(bytes).map_err(|_| protocol())?;
    match envelope {
        Envelope::Result {
            jsonrpc,
            id,
            result,
        } if jsonrpc == "2.0" => Ok(Frame::Reply(id, Ok(result))),
        Envelope::Error { jsonrpc, id, error } if jsonrpc == "2.0" => {
            Ok(Frame::Reply(id, Err(error.check()?)))
        }
        Envelope::Request {
            jsonrpc,
            id,
            method,
            params,
        } if jsonrpc == "2.0" && method == "call" => {
            let seq = id
                .strip_prefix("cb:")
                .and_then(|s| s.parse::<u64>().ok())
                .filter(|seq| (1..=MAX_ID).contains(seq) && id == format!("cb:{seq}"))
                .ok_or_else(protocol)?;
            Ok(Frame::Request(seq, params))
        }
        _ => Err(protocol()),
    }
}

pub(super) fn too_large() -> Fault {
    Fault::new("size_limit", "Cordis frame exceeds limit")
}

// Reject a single very large result before allocating another complete copy.
struct Counter(usize);

impl Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        if self.0 >= MAX_FRAME {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn measure(value: &impl serde::Serialize) -> Outcome<u32> {
    let mut count = Counter(0);
    serde_json::to_writer(&mut count, value).map_err(|_| too_large())?;
    Ok((count.0 + 1) as u32)
}

pub(super) fn encode(value: &Value) -> Outcome<Vec<u8>> {
    let mut bytes = serde_json::to_vec(value).map_err(|_| protocol())?;
    if bytes.len() >= MAX_FRAME {
        return Err(too_large());
    }
    bytes.push(b'\n');
    Ok(bytes)
}

pub(super) fn rejected(seq: u64, name: &'static str) -> Vec<u8> {
    encode(&json!({
        "jsonrpc":"2.0", "id":format!("cb:{seq}"),
        "error":{"code":-32000,"message":"Cordis callback failed","data":{"code":name}},
    }))
    .expect("fixed error frame")
}

pub(super) fn error_code(fault: &Fault) -> &'static str {
    match fault.code.as_str() {
        "forbidden" => "forbidden",
        "cancelled" | "cordis_cancelled" => "cancelled",
        "unavailable" | "cordis_unavailable" => "unavailable",
        "busy" | "cordis_busy" => "busy",
        "size_limit" | "cordis_size_limit" => "size_limit",
        "plugin_timeout" | "cordis_timeout" => "timeout",
        _ => "callback_failed",
    }
}
