mod cli;
mod client;
mod distribution;
mod fleet;
mod gateway;
mod host;
mod http;
#[cfg(target_os = "linux")]
mod identity;
mod library;
mod local;
#[cfg(target_os = "linux")]
mod management;
mod native;
#[cfg(target_os = "linux")]
mod probes;
mod proxy;
mod relay;
#[cfg(target_os = "linux")]
mod supervisor;
mod worker;

use clap::Parser;

#[tokio::main(worker_threads = 4)]
async fn main() -> std::process::ExitCode {
    if let Err(e) = cli::Cli::parse().run().await {
        eprintln!("agentdrome: {e:#}");
        std::process::ExitCode::FAILURE
    } else {
        std::process::ExitCode::SUCCESS
    }
}
