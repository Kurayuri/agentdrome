//! Opt-in SSE gating. Retain delimiters exactly, including a CRLF split
//! across transport reads. Never emit a prefix of an undecided block.
use super::{Meter, observe};
use crate::filters;
use agentdrome_plugin_sdk::Context;
use anyhow::{Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::Response;
use serde_json::{Value, json};

#[cfg(test)]
mod tests;

const BLOCK_LIMIT: usize = 256 * 1024;

#[derive(Default)]
struct Blocks {
    bytes: Vec<u8>,
    nonempty_line: bool,
    pending_cr: bool,
}

impl Blocks {
    // A transport error writing to the host propagates as cancellation.
    // A rejected or corrupt block returns false and stops consumption.
    fn end_line(&mut self, accept: &mut impl FnMut(&[u8]) -> Result<bool>) -> Result<bool> {
        if std::mem::take(&mut self.nonempty_line) {
            return Ok(true);
        }
        if std::str::from_utf8(&self.bytes).is_err() || !accept(&self.bytes)? {
            return Ok(false);
        }
        self.bytes.clear();
        Ok(true)
    }

    fn feed(
        &mut self,
        bytes: &[u8],
        eof: bool,
        mut accept: impl FnMut(&[u8]) -> Result<bool>,
    ) -> Result<bool> {
        for &byte in bytes {
            if std::mem::take(&mut self.pending_cr)
                && byte != b'\n'
                && !self.end_line(&mut accept)?
            {
                return Ok(false);
            }
            if self.bytes.len() == BLOCK_LIMIT {
                return Ok(false);
            }
            self.bytes.push(byte);
            match byte {
                b'\r' => self.pending_cr = true,
                b'\n' => {
                    if !self.end_line(&mut accept)? {
                        return Ok(false);
                    }
                }
                _ => self.nonempty_line = true,
            }
        }
        if !eof {
            return Ok(true);
        }
        if std::mem::take(&mut self.pending_cr) && !self.end_line(&mut accept)? {
            return Ok(false);
        }
        Ok(self.bytes.is_empty())
    }
}

pub(super) async fn forward(
    ctx: &mut Context,
    mut response: Response,
    mut meter: Option<Meter>,
    mut filter: filters::EventFilter,
) -> Result<Value> {
    let code = response.status().as_u16();
    let mut blocks = Blocks::default();
    loop {
        let chunk = match response.chunk().await {
            Ok(chunk) => chunk,
            Err(_) => {
                if let Some(m) = meter {
                    ctx.emit(json!({"observation":m.failed(Some(code))}))?;
                }
                if !blocks.bytes.is_empty() {
                    return Ok(filters::event_failure());
                }
                bail!("upstream stream interrupted");
            }
        };
        let eof = chunk.is_none();
        if !blocks.feed(chunk.as_deref().unwrap_or_default(), eof, |block| {
            observe(ctx, &mut meter, block, code, true, false)?;
            if !filter.allow(block, |cap, input| ctx.call(cap, input)) {
                return Ok(false);
            }
            for part in block.chunks(16 * 1024) {
                ctx.emit(json!({"chunk":STANDARD.encode(part)}))?;
            }
            Ok(true)
        })? {
            if let Some(m) = meter {
                ctx.emit(json!({"observation":m.failed(Some(code))}))?;
            }
            // Headers already went out. Tell only the host to interrupt the
            // stream; there is no synthetic public event or retry marker.
            return Ok(filters::event_failure());
        }
        if eof {
            if let Some(m) = meter {
                ctx.emit(json!({"observation":m.finish(code,true)}))?;
            }
            return Ok(json!({"status":code}));
        }
    }
}
