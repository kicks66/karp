//! Project Runner — reads `cmux.json` from the working directory and provides
//! setup/dev lifecycle management, matching the pattern from K-mux (cmux-fork).
//!
//! The runner:
//! 1. Watches for `cmux.json` in the terminal's working directory (walks up).
//! 2. Parses `setup` and `dev` actions from the config.
//! 3. Falls back to auto-detection when no config is present.
//! 4. Creates terminal tabs for running setup/dev commands.
//! 5. Tracks state and exposes it for sidebar display.

pub mod config;

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use config::{ProjectAction, ProjectConfig};
use warpui::{Entity, ModelContext, SingletonEntity};

use crate::pane_group::{NewTerminalOptions, PanesLayout};

/// Marker file that tracks whether setup has been run.
const SETUP_MARKER_DIR: &str = ".cmux";
const SETUP_MARKER_FILE: &str = "setup-complete";

/// State of a project action (setup or dev).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionState {
    /// No action in progress.
    Idle,
    /// Action is running in a terminal tab.
    Running,
    /// Setup completed successfully (setup only — dev just stays Running).
    Completed,
    /// Action failed to start.
    Failed,
}

/// Identifies which action kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionKind {
    Setup,
    Dev,
}

impl ActionKind {
    fn as_str(&self) -> &'static str {
        match self {
            ActionKind::Setup => "setup",
            ActionKind::Dev => "dev",
        }
    }

    fn tab_title(&self) -> &'static str {
        match self {
            ActionKind::Setup => "Setup",
            ActionKind::Dev => "Dev",
        }
    }
}

/// Status entry for sidebar display.
#[derive(Debug, Clone)]
pub struct ProjectStatusEntry {
    pub key: String,
    pub label: String,
    pub state: ActionState,
}

/// Events emitted by the ProjectRunnerModel.
pub enum ProjectRunnerEvent {
    /// The resolved config or action states changed — UI should re-render.
    StatusChanged,
    /// Request to create a new terminal tab for an action.
    RunAction {
        kind: ActionKind,
        action: ProjectAction,
        project_dir: PathBuf,
    },
}

/// Singleton model that manages project runner state.
///
/// Lives in the app context and is queried by workspace views for sidebar display.
/// When a directory changes, the workspace updates this model's directory, which
/// triggers config reload.
pub struct ProjectRunnerModel {
    /// Current project directory being tracked.
    project_dir: Option<PathBuf>,
    /// Loaded config (from cmux.json or auto-detection).
    config: Option<ProjectConfig>,
    /// State of setup action.
    setup_state: ActionState,
    /// State of dev action.
    dev_state: ActionState,
}

impl ProjectRunnerModel {
    pub fn new(_ctx: &mut ModelContext<Self>) -> Self {
        Self {
            project_dir: None,
            config: None,
            setup_state: ActionState::Idle,
            dev_state: ActionState::Idle,
        }
    }

    /// Update the project directory. Reloads config from the new directory.
    pub fn set_project_dir(&mut self, dir: Option<PathBuf>, ctx: &mut ModelContext<Self>) {
        if self.project_dir == dir {
            return;
        }
        self.project_dir = dir;
        self.reload_config(ctx);
    }

    /// Reload the config from disk.
    pub fn reload_config(&mut self, ctx: &mut ModelContext<Self>) {
        self.config = None;

        if let Some(dir) = &self.project_dir {
            // Try to find and parse cmux.json
            if let Some(config_path) = config::find_config(dir) {
                self.config = config::parse_config(&config_path);
            }
        }

        // Check if setup was already run
        if let Some(dir) = &self.project_dir {
            if has_setup_marker(dir) && self.setup_state == ActionState::Idle {
                self.setup_state = ActionState::Completed;
            }
        }

        ctx.emit(ProjectRunnerEvent::StatusChanged);
    }

    /// Get the resolved setup action (config or auto-detected).
    pub fn resolved_setup(&self) -> Option<ProjectAction> {
        if let Some(config) = &self.config {
            if config.setup.is_some() {
                return config.setup.clone();
            }
        }
        self.project_dir
            .as_ref()
            .and_then(|dir| config::auto_detect_setup(dir))
    }

    /// Get the resolved dev action (config or auto-detected).
    pub fn resolved_dev(&self) -> Option<ProjectAction> {
        if let Some(config) = &self.config {
            if config.dev.is_some() {
                return config.dev.clone();
            }
        }
        self.project_dir
            .as_ref()
            .and_then(|dir| config::auto_detect_dev(dir))
    }

    /// Whether setup or dev actions are available.
    pub fn has_setup(&self) -> bool {
        self.resolved_setup().is_some()
    }

    pub fn has_dev(&self) -> bool {
        self.resolved_dev().is_some()
    }

    /// Current states.
    pub fn setup_state(&self) -> ActionState {
        self.setup_state
    }

    pub fn dev_state(&self) -> ActionState {
        self.dev_state
    }

    /// Run the setup action. Emits a RunAction event for the workspace to handle.
    pub fn run_setup(&mut self, ctx: &mut ModelContext<Self>) {
        let Some(action) = self.resolved_setup() else {
            return;
        };
        let Some(dir) = self.project_dir.clone() else {
            return;
        };

        self.setup_state = ActionState::Running;
        ctx.emit(ProjectRunnerEvent::RunAction {
            kind: ActionKind::Setup,
            action,
            project_dir: dir,
        });
        ctx.emit(ProjectRunnerEvent::StatusChanged);
    }

    /// Run the dev action. Emits a RunAction event for the workspace to handle.
    pub fn run_dev(&mut self, ctx: &mut ModelContext<Self>) {
        let Some(action) = self.resolved_dev() else {
            return;
        };
        let Some(dir) = self.project_dir.clone() else {
            return;
        };

        self.dev_state = ActionState::Running;
        ctx.emit(ProjectRunnerEvent::RunAction {
            kind: ActionKind::Dev,
            action,
            project_dir: dir,
        });
        ctx.emit(ProjectRunnerEvent::StatusChanged);
    }

    /// Mark setup as completed (called after tab creation succeeds).
    pub fn mark_setup_completed(&mut self, ctx: &mut ModelContext<Self>) {
        self.setup_state = ActionState::Completed;
        if let Some(dir) = &self.project_dir {
            write_setup_marker(dir);
        }
        ctx.emit(ProjectRunnerEvent::StatusChanged);
    }

    /// Mark setup as failed.
    pub fn mark_setup_failed(&mut self, ctx: &mut ModelContext<Self>) {
        self.setup_state = ActionState::Failed;
        ctx.emit(ProjectRunnerEvent::StatusChanged);
    }

    /// Stop the dev action (mark idle).
    pub fn stop_dev(&mut self, ctx: &mut ModelContext<Self>) {
        self.dev_state = ActionState::Idle;
        ctx.emit(ProjectRunnerEvent::StatusChanged);
    }

    /// Called when a project action tab is closed externally.
    pub fn action_tab_closed(&mut self, kind: ActionKind, ctx: &mut ModelContext<Self>) {
        match kind {
            ActionKind::Setup => {
                self.setup_state = ActionState::Idle;
            }
            ActionKind::Dev => {
                self.dev_state = ActionState::Idle;
            }
        }
        ctx.emit(ProjectRunnerEvent::StatusChanged);
    }

    /// Get status entries for sidebar display.
    pub fn status_entries(&self) -> Vec<ProjectStatusEntry> {
        let mut entries = Vec::new();

        match self.setup_state {
            ActionState::Idle => {}
            ActionState::Running => {
                entries.push(ProjectStatusEntry {
                    key: "project.setup".to_owned(),
                    label: "Setup running...".to_owned(),
                    state: ActionState::Running,
                });
            }
            ActionState::Completed => {
                entries.push(ProjectStatusEntry {
                    key: "project.setup".to_owned(),
                    label: "Setup complete".to_owned(),
                    state: ActionState::Completed,
                });
            }
            ActionState::Failed => {
                entries.push(ProjectStatusEntry {
                    key: "project.setup".to_owned(),
                    label: "Setup failed".to_owned(),
                    state: ActionState::Failed,
                });
            }
        }

        match self.dev_state {
            ActionState::Idle => {}
            ActionState::Running => {
                entries.push(ProjectStatusEntry {
                    key: "project.dev".to_owned(),
                    label: "Dev server running".to_owned(),
                    state: ActionState::Running,
                });
            }
            ActionState::Completed => {}
            ActionState::Failed => {
                entries.push(ProjectStatusEntry {
                    key: "project.dev".to_owned(),
                    label: "Dev server stopped".to_owned(),
                    state: ActionState::Failed,
                });
            }
        }

        entries
    }

    pub fn project_dir(&self) -> Option<&Path> {
        self.project_dir.as_deref()
    }
}

/// Build `NewTerminalOptions` for a project action.
pub fn terminal_options_for_action(
    action: &ProjectAction,
    kind: ActionKind,
    project_dir: &Path,
) -> (NewTerminalOptions, Option<PathBuf>) {
    let resolved_cwd = config::resolve_cwd(action.cwd.as_deref(), project_dir);

    let mut env_vars: HashMap<OsString, OsString> = HashMap::new();
    env_vars.insert("KARP_PROJECT_ACTION".into(), kind.as_str().into());

    if let Some(extra_env) = &action.env {
        for (k, v) in extra_env {
            env_vars.insert(k.into(), v.into());
        }
    }

    let opts = NewTerminalOptions {
        shell: None,
        initial_directory: Some(resolved_cwd.clone()),
        env_vars,
        hide_homepage: true,
        ..Default::default()
    };

    // Generate the shell script
    let script_path = config::write_action_script(action, kind.as_str(), &resolved_cwd);

    (opts, script_path)
}

/// Build a `PanesLayout` for an action's terminal tab.
pub fn panes_layout_for_action(action: &ProjectAction, kind: ActionKind, project_dir: &Path) -> PanesLayout {
    let (opts, _script_path) = terminal_options_for_action(action, kind, project_dir);
    PanesLayout::SingleTerminal(Box::new(opts))
}

/// Check if the setup marker file exists.
fn has_setup_marker(dir: &Path) -> bool {
    dir.join(SETUP_MARKER_DIR)
        .join(SETUP_MARKER_FILE)
        .exists()
}

/// Write the setup marker file.
fn write_setup_marker(dir: &Path) {
    let marker_dir = dir.join(SETUP_MARKER_DIR);
    let _ = std::fs::create_dir_all(&marker_dir);
    let marker_path = marker_dir.join(SETUP_MARKER_FILE);
    let timestamp = chrono::Utc::now().to_rfc3339();
    let _ = std::fs::write(&marker_path, timestamp.as_bytes());
}

impl Entity for ProjectRunnerModel {
    type Event = ProjectRunnerEvent;
}

impl SingletonEntity for ProjectRunnerModel {}
