//! Agent interface (MCP) for Tuneport.
//!
//! Served inside the app process over loopback Streamable HTTP at
//! `http://127.0.0.1:{mcp_port}/mcp` using `rmcp` (spec `06-mcp.md`). The
//! server rides on the same `tuneport-core` domain functions the UI uses and
//! only receives a [`tuneport_core::QueueFacade`], so approval/rejection stay
//! human-only (`05-queue.md` gate 6).

#![forbid(unsafe_code)]

mod config;
mod error;
mod server;
mod wire;

pub use config::{LiveConfig, McpConfig};
pub use error::{Error, Result};
pub use server::{BoundMcpServer, TuneportMcp};

#[cfg(test)]
mod tests;
