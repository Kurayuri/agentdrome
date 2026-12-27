//! Independently installable Codex collector for checking a rebuild without
//! trusting the incremental collector's file cache or modification times.
use agentdrome_usage::{Scanner, run};

fn main() -> anyhow::Result<()> {
    run(Scanner::Rescan)
}
