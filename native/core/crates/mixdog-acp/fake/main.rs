//! The program of the fake agent (`agent.rs`). It has the library's MCP bridge as source and links nothing else of the
//! library: linked, it is a program of 400 MB, which every test's agent processes load and the installs copy.

extern crate self as mixdog_acp;

#[allow(dead_code, reason = "the daemon's side of the bridge is not the fake's")]
#[path = "../src/mcp_bridge.rs"]
pub mod mcp_bridge;

mod agent;

fn main() {
    agent::run(std::env::args().skip(1).collect());
}
