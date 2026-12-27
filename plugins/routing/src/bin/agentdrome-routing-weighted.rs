fn main() -> anyhow::Result<()> {
    agentdrome_routing::serve(agentdrome_routing::Policy::Weighted)
}
