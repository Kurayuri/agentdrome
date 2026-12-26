fn main() -> anyhow::Result<()> {
    agentdrome_filters::run(agentdrome_filters::Stage::Events)
}
