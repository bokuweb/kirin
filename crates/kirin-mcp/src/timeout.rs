use kirin_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// Checked request deadline in milliseconds, shared by tools and resources.
/// The upper bound also fits runtimes that use signed 32-bit timers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct McpRequestTimeout(u64);
impl McpRequestTimeout {
    pub fn try_new(milliseconds: u64) -> Result<Self> {
        if !(1..=2_147_483_647).contains(&milliseconds) {
            return Err(Error::Invalid("MCP request timeout".into()));
        }
        Ok(Self(milliseconds))
    }
    pub fn duration(self) -> Duration {
        Duration::from_millis(self.0)
    }
}
impl Default for McpRequestTimeout {
    fn default() -> Self {
        Self::try_new(60_000).expect("valid MCP request timeout default")
    }
}
impl TryFrom<u64> for McpRequestTimeout {
    type Error = Error;
    fn try_from(milliseconds: u64) -> Result<Self> {
        Self::try_new(milliseconds)
    }
}
impl From<McpRequestTimeout> for u64 {
    fn from(timeout: McpRequestTimeout) -> Self {
        timeout.0
    }
}
