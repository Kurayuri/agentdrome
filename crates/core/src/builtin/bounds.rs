//! Count compact JSON including escaped strings without storing a second
//! serialized payload. Match v1's newline, outer object and nesting limits.
use agentdrome_contracts::{Call, Fault, MAX_FRAME, Outcome};
use serde::Serialize;
use serde_json::{Value, ser::Formatter};
use std::io::{self, Write};

// The empty resolution table is the only one a pure handler can receive.
const INVOKE: usize = br#"{"jsonrpc":"2.0","id":1,"method":"invoke","params":null,"resolved":{}}"#
    .len()
    - b"null".len()
    + 1;
const REPLY: usize = br#"{"jsonrpc":"2.0","id":1,"result":null}"#.len() - b"null".len() + 1;

struct Remaining(usize);

impl Write for Remaining {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// A local caller can construct a Value deeper than the v1 decoder accepts.
// Stop serialization before recursively cloning or passing it to the handler.
struct Depth(usize);

impl Depth {
    fn enter(&mut self) -> io::Result<()> {
        self.0 = self.0.checked_sub(1).ok_or(io::ErrorKind::InvalidData)?;
        Ok(())
    }
}

impl Formatter for Depth {
    fn begin_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.enter()?;
        writer.write_all(b"[")
    }
    fn end_array<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.0 += 1;
        writer.write_all(b"]")
    }
    fn begin_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.enter()?;
        writer.write_all(b"{")
    }
    fn end_object<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        self.0 += 1;
        writer.write_all(b"}")
    }
}

fn measure(value: &impl Serialize, overhead: usize) -> Outcome<()> {
    let mut encoder =
        serde_json::Serializer::with_formatter(Remaining(MAX_FRAME - overhead), Depth(126));
    value.serialize(&mut encoder).map_err(|_| {
        Fault::new(
            "size_limit",
            "Builtin payload exceeds the size or depth limit",
        )
    })
}

pub(super) fn input(call: &Call) -> Outcome<()> {
    measure(call, INVOKE)
}

pub(super) fn output(result: &Outcome<Value>) -> Outcome<()> {
    match result {
        Ok(value) => measure(value, REPLY),
        Err(error) => measure(error, REPLY),
    }
}
