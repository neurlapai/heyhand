//! The controller side of remote-computer-use: the tool layer over a host
//! connection, the MCP server that offers it to an agent, and a Claude agent.

pub mod agent;
pub mod bridge;
pub mod computer;
pub mod mcp;
