fn main() -> anyhow::Result<()> {
    agentdrome_accounts::serve(agentdrome_accounts::Policy::Threshold)
}
