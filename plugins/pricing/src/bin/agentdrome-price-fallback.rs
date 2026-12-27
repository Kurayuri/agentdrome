use agentdrome_pricing::{Policy, run};

fn main() -> anyhow::Result<()> {
    run(Policy::Fallback)
}
