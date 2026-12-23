//! Persistent user configuration management for ScanForge.
//!
//! Stores SonarQube connection details, auto-generated tokens, and optional
//! GitHub credentials in `~/.scanforge/config.json` with `0600` permissions on Unix.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// Persisted NidoQube settings shared between the Rust CLI and IDE extension.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GotiConfig {
    /// Base URL of the SonarQube server (e.g. `http://localhost:9000`).
    pub sonar_url: String,
    /// SonarQube project/user analysis token.
    pub sonar_token: String,
    /// Admin username used only during initial local auto-setup.
    pub sonar_admin_user: String,
    /// Admin password used only during initial local auto-setup.
    pub sonar_admin_password: String,
    /// Default SonarQube project key.
    pub project_key: String,
    /// Optional GitHub username for authenticated HTTPS pushes.
    pub github_user: String,
    /// Optional GitHub Personal Access Token for pushes, PR creation, Checks, and comments.
    pub github_token: String,
    /// Whether to invoke `sonar-scanner-npm` via `sudo` on Unix.
    pub use_sudo: bool,
}

impl Default for GotiConfig {
    fn default() -> Self {
        Self {
            sonar_url: "http://localhost:9000".to_string(),
            sonar_token: String::new(),
            sonar_admin_user: "admin".to_string(),
            sonar_admin_password: "admin".to_string(),
            project_key: String::new(),
            github_user: String::new(),
            github_token: String::new(),
            use_sudo: false,
        }
    }
}

/// Resolves the path to the user configuration JSON file (`~/.scanforge/config.json`).
pub fn config_path() -> PathBuf {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".scanforge").join("config.json")
}

/// Loads persisted config from disk (migrating from `~/.goti-scanner/config.json` if present).
pub fn load_config() -> GotiConfig {
    let path = config_path();
    if let Ok(content) = fs::read_to_string(&path) {
        if let Ok(cfg) = serde_json::from_str::<GotiConfig>(&content) {
            return cfg;
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    let legacy = PathBuf::from(home).join(".goti-scanner").join("config.json");
    if let Ok(content) = fs::read_to_string(&legacy) {
        if let Ok(cfg) = serde_json::from_str::<GotiConfig>(&content) {
            return cfg;
        }
    }
    GotiConfig::default()
}

/// Writes the configuration to disk and restricts permissions to owner-only (`0600`) on Unix.
pub fn save_config(cfg: &GotiConfig) -> Result<PathBuf, String> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create config dir: {}", e))?;
    }
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| format!("Failed to serialize config: {}", e))?;
    fs::write(&path, json).map_err(|e| format!("Failed to write config: {}", e))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }

    Ok(path)
}
