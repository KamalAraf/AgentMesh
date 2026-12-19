//! AgentMesh: local on-demand broker that lets AI agents talk and work together.

mod broker;
mod chat;
mod cli;
mod client;
mod identity;
mod log;
mod mcp;
mod merge;
mod model;
mod node;
mod repo;
mod sys;
mod task;
mod worker;

fn main() -> std::process::ExitCode {
    cli::run()
}
