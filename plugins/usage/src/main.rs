use agentdrome_usage::{Scanner, run};

fn main() -> anyhow::Result<()> {
    run(Scanner::Incremental)
}
