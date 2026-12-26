use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Serialize, Deserialize)]
pub struct McpEndpointDiscovery {
    pub url: String,
    pub token: String,
    pub webhook_secret: String,
}

pub fn write_mcp_discovery(
    path: &Path,
    url: &str,
    token: &str,
    webhook_secret: &str,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let discovery = McpEndpointDiscovery {
        url: url.to_string(),
        token: token.to_string(),
        webhook_secret: webhook_secret.to_string(),
    };
    let json = serde_json::to_string_pretty(&discovery)?;
    std::fs::write(path, json)?;
    Ok(())
}
