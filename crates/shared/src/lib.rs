//! [Claude] What both halves of Voice Control MCP agree on: the configuration of the owner, the MCP tools that voice
//! [Claude] Claude sees and their actions, and the messages between the MCP server on Cloudflare and the daemons.
//! [Claude] It compiles both natively (the daemon) and to WebAssembly (the MCP server), so it uses no system services.

pub mod config;
pub mod js;
pub mod protocol;

pub use config::{Config, MachineConfig, capital, machine_named};
