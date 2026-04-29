//! Parsing for `cmux.json` project configuration files.
//!
//! Mirrors the config format used by K-mux (cmux-fork):
//! - `setup`: one-shot setup command (e.g. `pnpm install`)
//! - `dev`: long-running dev server command (e.g. `pnpm turbo dev`)

use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// The filename we look for in project directories.
pub const CONFIG_FILENAME: &str = "cmux.json";

/// Top-level config file structure, matching K-mux's `CmuxConfigFile`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ProjectConfig {
    /// One-shot setup command (install deps, run migrations, etc).
    pub setup: Option<ProjectAction>,
    /// Long-running dev server command.
    pub dev: Option<ProjectAction>,
}

/// A single project action (setup or dev).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct ProjectAction {
    /// The shell command to run.
    pub command: String,
    /// Optional env files to source before running.
    #[serde(default, rename = "env_file")]
    pub env_file: Option<Vec<String>>,
    /// Optional extra environment variables.
    #[serde(default)]
    pub env: Option<HashMap<String, String>>,
    /// Working directory (relative to project root, or absolute).
    #[serde(default)]
    pub cwd: Option<String>,
    /// Human-readable description.
    #[serde(default)]
    pub description: Option<String>,
}

/// Parse a `cmux.json` file from the given path.
pub fn parse_config(path: &Path) -> Option<ProjectConfig> {
    let data = std::fs::read(path).ok()?;
    if data.is_empty() {
        return None;
    }
    match serde_json::from_slice::<ProjectConfig>(&data) {
        Ok(config) => Some(config),
        Err(err) => {
            log::warn!("Failed to parse {}: {err}", path.display());
            None
        }
    }
}

/// Walk up from `start_dir` looking for a `cmux.json` file.
/// Returns the path to the config file if found.
pub fn find_config(start_dir: &Path) -> Option<PathBuf> {
    let mut current = start_dir.to_path_buf();
    loop {
        let candidate = current.join(CONFIG_FILENAME);
        if candidate.exists() {
            return Some(candidate);
        }
        if !current.pop() {
            break;
        }
    }
    None
}

/// Resolve a `cwd` field relative to a base directory.
/// Handles absolute paths, `~`, `.`, and relative paths.
pub fn resolve_cwd(cwd: Option<&str>, base: &Path) -> PathBuf {
    let Some(cwd) = cwd else {
        return base.to_path_buf();
    };
    if cwd.is_empty() || cwd == "." {
        return base.to_path_buf();
    }
    if cwd.starts_with("~/") || cwd == "~" {
        if let Some(home) = dirs::home_dir() {
            if cwd == "~" {
                return home;
            }
            return home.join(&cwd[2..]);
        }
    }
    let path = Path::new(cwd);
    if path.is_absolute() {
        return path.to_path_buf();
    }
    base.join(cwd)
}

/// Auto-detect a setup action by checking for common lock files.
pub fn auto_detect_setup(dir: &Path) -> Option<ProjectAction> {
    let checks: &[(&str, &str, &str)] = &[
        ("pnpm-lock.yaml", "pnpm install", "Install dependencies (pnpm)"),
        ("yarn.lock", "yarn install", "Install dependencies (yarn)"),
        ("package-lock.json", "npm install", "Install dependencies (npm)"),
        ("Gemfile.lock", "bundle install", "Install dependencies (bundler)"),
        (
            "requirements.txt",
            "pip install -r requirements.txt",
            "Install dependencies (pip)",
        ),
        ("Cargo.toml", "cargo build", "Build project (cargo)"),
        ("go.mod", "go mod download", "Download dependencies (go)"),
    ];
    for &(file, cmd, desc) in checks {
        if dir.join(file).exists() {
            return Some(ProjectAction {
                command: cmd.to_owned(),
                env_file: None,
                env: None,
                cwd: None,
                description: Some(desc.to_owned()),
            });
        }
    }
    None
}

/// Auto-detect a dev action by checking for common project patterns.
pub fn auto_detect_dev(dir: &Path) -> Option<ProjectAction> {
    // Turborepo monorepo
    if dir.join("turbo.json").exists() {
        let pm = detect_package_manager(dir);
        return Some(ProjectAction {
            command: format!("{pm} turbo dev"),
            env_file: None,
            env: None,
            cwd: None,
            description: Some("Start dev servers (turborepo)".to_owned()),
        });
    }

    // package.json with "dev" script
    if let Some(has_dev) = check_package_json_dev_script(dir) {
        if has_dev {
            let pm = detect_package_manager(dir);
            return Some(ProjectAction {
                command: format!("{pm} run dev"),
                env_file: None,
                env: None,
                cwd: None,
                description: Some(format!("Start dev server ({pm})")),
            });
        }
    }

    // Rails
    if dir.join("bin/rails").exists() {
        return Some(ProjectAction {
            command: "bin/rails server".to_owned(),
            env_file: None,
            env: None,
            cwd: None,
            description: Some("Start Rails server".to_owned()),
        });
    }

    // Django
    if dir.join("manage.py").exists() {
        return Some(ProjectAction {
            command: "python manage.py runserver".to_owned(),
            env_file: None,
            env: None,
            cwd: None,
            description: Some("Start Django server".to_owned()),
        });
    }

    // Cargo
    if dir.join("Cargo.toml").exists() {
        return Some(ProjectAction {
            command: "cargo run".to_owned(),
            env_file: None,
            env: None,
            cwd: None,
            description: Some("Run project (cargo)".to_owned()),
        });
    }

    None
}

fn detect_package_manager(dir: &Path) -> &'static str {
    if dir.join("pnpm-lock.yaml").exists() {
        "pnpm"
    } else if dir.join("yarn.lock").exists() {
        "yarn"
    } else {
        "npm"
    }
}

fn check_package_json_dev_script(dir: &Path) -> Option<bool> {
    let path = dir.join("package.json");
    let data = std::fs::read(&path).ok()?;
    let json: serde_json::Value = serde_json::from_slice(&data).ok()?;
    let has_dev = json
        .get("scripts")
        .and_then(|s| s.get("dev"))
        .is_some();
    Some(has_dev)
}

/// Generate a shell script for an action (setup or dev), matching K-mux's pattern.
/// Writes to `.cmux/{kind}.sh` in the resolved working directory.
pub fn write_action_script(
    action: &ProjectAction,
    kind: &str,
    resolved_cwd: &Path,
) -> Option<PathBuf> {
    let cmux_dir = resolved_cwd.join(".cmux");
    std::fs::create_dir_all(&cmux_dir).ok()?;

    let script_path = cmux_dir.join(format!("{kind}.sh"));
    let mut lines = vec![
        "#!/bin/bash".to_owned(),
        format!("# Generated by Karp ProjectRunner — do not edit"),
        format!("cd \"{}\"", resolved_cwd.display()),
        String::new(),
    ];

    // Source env files
    if let Some(env_files) = &action.env_file {
        for file in env_files {
            let resolved = if file.starts_with('/') {
                file.clone()
            } else {
                resolved_cwd.join(file).to_string_lossy().to_string()
            };
            lines.push(format!(
                "[ -f \"{resolved}\" ] && set -a && source \"{resolved}\" && set +a"
            ));
        }
        lines.push(String::new());
    }

    // Run the command
    lines.push(action.command.clone());

    let content = lines.join("\n") + "\n";
    std::fs::write(&script_path, content.as_bytes()).ok()?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755));
    }

    Some(script_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn resolve_cwd_none_returns_base() {
        let base = Path::new("/home/user/project");
        assert_eq!(resolve_cwd(None, base), base);
    }

    #[test]
    fn resolve_cwd_dot_returns_base() {
        let base = Path::new("/home/user/project");
        assert_eq!(resolve_cwd(Some("."), base), base);
    }

    #[test]
    fn resolve_cwd_relative_joins_base() {
        let base = Path::new("/home/user/project");
        assert_eq!(
            resolve_cwd(Some("apps/web"), base),
            Path::new("/home/user/project/apps/web")
        );
    }

    #[test]
    fn resolve_cwd_absolute_ignores_base() {
        let base = Path::new("/home/user/project");
        assert_eq!(resolve_cwd(Some("/tmp/other"), base), Path::new("/tmp/other"));
    }

    #[test]
    fn parse_minimal_config() {
        let json = r#"{"setup": {"command": "pnpm install"}, "dev": {"command": "pnpm dev"}}"#;
        let config: ProjectConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.setup.unwrap().command, "pnpm install");
        assert_eq!(config.dev.unwrap().command, "pnpm dev");
    }

    #[test]
    fn parse_config_with_env() {
        let json = r#"{
            "setup": {
                "command": "pnpm install",
                "env_file": [".env.local"],
                "env": {"NODE_ENV": "development"},
                "cwd": ".",
                "description": "Install all deps"
            }
        }"#;
        let config: ProjectConfig = serde_json::from_str(json).unwrap();
        let setup = config.setup.unwrap();
        assert_eq!(setup.env_file.unwrap(), vec![".env.local"]);
        assert_eq!(setup.env.unwrap().get("NODE_ENV").unwrap(), "development");
    }
}
