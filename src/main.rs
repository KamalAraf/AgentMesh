//! AgentMesh: broker locale on-demand che fa parlare e lavorare insieme gli agenti AI.

mod broker;
mod chat;
mod cli;
mod client;
mod log;
mod mcp;
mod merge;
mod model;
mod task;
mod repo;
mod win;
mod worker;

fn main() -> std::process::ExitCode {
    cli::run()
}
