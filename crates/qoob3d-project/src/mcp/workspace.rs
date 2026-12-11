//! The workspace of `qoob3d mcp --root <ROOT>` (AG-MC-13..16, ADR-0054):
//! the projects are the folders directly under ROOT that hold
//! `qoob3d.toml`. A project is named by its folder name, so no tool reaches
//! a path outside ROOT: the name is one path component, and a symlink in
//! its place is not followed.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, bail};
use qoob3d_core::project::layout;
use serde_json::{Value, json};

use super::tools::Refusal;
use crate::client::ProjectDir;
use crate::init;

/// Longest project name in bytes.
const MAX_NAME: usize = 64;

pub(super) struct Workspace {
    root: PathBuf,
}

/// What to do about a workspace folder that is not there (AG-MC-13).
const ROOT_GONE: &str = "does not exist; if it was renamed or moved, the human changes the folder \
                         after --root in the configuration of the MCP client and restarts it";

/// A project name is one plain folder name (AG-MC-16).
fn valid(name: &str) -> Result<(), Refusal> {
    let plain = !name.chars().any(|c| c.is_control() || c == '/' || c == '\\');
    if name.is_empty()
        || name.len() > MAX_NAME
        || !plain
        || name.starts_with('.')
        || name != name.trim()
    {
        return Err(Refusal(
            "bad_request",
            format!(
                "{name:?} is not a project name: a folder name of 1 to {MAX_NAME} bytes without \
                 '/', '\\' or control characters, not starting with '.', no space at either end"
            ),
        ));
    }
    Ok(())
}

/// A real folder (no symlink) that holds `qoob3d.toml`.
fn is_project(dir: &Path) -> bool {
    dir.symlink_metadata().is_ok_and(|m| m.is_dir()) && dir.join(layout::CONFIG_FILE).is_file()
}

/// `git init` in `dir`; the reason if it fails.
fn git_init(dir: &Path) -> Result<(), String> {
    let out = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
}

impl Workspace {
    /// # Errors
    /// `root` is no folder.
    pub(super) fn open(root: &Path) -> anyhow::Result<Self> {
        if !root.is_dir() {
            bail!("the workspace folder {} {ROOT_GONE}", root.display());
        }
        let root = root.canonicalize().with_context(|| format!("resolving {}", root.display()))?;
        Ok(Self { root })
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    /// The workspace folder may be renamed while the server runs (AG-MC-13).
    fn present(&self) -> Result<(), Refusal> {
        if self.root.is_dir() {
            return Ok(());
        }
        let root = self.root.display();
        Err(Refusal("not_found", format!("the workspace folder {root} {ROOT_GONE}")))
    }

    /// The project `name` of the workspace (the `in_project` of a tool).
    pub(super) fn project(&self, name: &str) -> Result<ProjectDir, Refusal> {
        valid(name)?;
        self.present()?;
        let dir = self.root.join(name);
        if !is_project(&dir) {
            return Err(Refusal(
                "not_found",
                format!(
                    "no project {name:?} in the workspace; project_list shows the projects, \
                     project_create makes a new one"
                ),
            ));
        }
        ProjectDir::open(&dir).map_err(|e| Refusal("not_found", format!("{e:#}")))
    }

    /// `project_list` (AG-MC-14): `{root, projects: [{name}]}`, by name.
    pub(super) fn list(&self) -> Result<Value, Refusal> {
        self.present()?;
        let entries = std::fs::read_dir(&self.root).map_err(|e| {
            Refusal("io", format!("reading the workspace {}: {e}", self.root.display()))
        })?;
        let mut names: Vec<String> = entries
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .filter(|name| valid(name).is_ok() && is_project(&self.root.join(name)))
            .collect();
        names.sort();
        let projects: Vec<Value> = names.iter().map(|name| json!({"name": name})).collect();
        Ok(json!({"root": self.root, "projects": projects}))
    }

    /// `project_create` (AG-MC-15): a new folder with the skeleton of
    /// `qoob3d init` and a Git repository, which `save_state` needs.
    /// Whatever already has the name is left alone.
    pub(super) fn create(&self, name: &str) -> Result<Value, Refusal> {
        valid(name)?;
        self.present()?;
        let dir = self.root.join(name);
        let failed = |e: String| Refusal("io", format!("creating the project {name:?}: {e}"));
        match std::fs::create_dir(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let what = if is_project(&dir) {
                    "the project already exists"
                } else {
                    "a file or folder of that name exists and is not a QOOB3D project (the \
                     human can make it one with `qoob3d init`)"
                };
                return Err(Refusal("bad_request", format!("project_create {name:?}: {what}")));
            }
            Err(e) => return Err(failed(e.to_string())),
        }
        init::create(&dir).map_err(|e| failed(format!("{e:#}")))?;
        let mut result = json!({"project": name, "dir": dir, "git": true});
        if let Err(reason) = git_init(&dir) {
            result["git"] = json!(false);
            result["note"] = json!(format!(
                "git init failed ({reason}); save_state needs a Git repository in the project \
                 folder"
            ));
        }
        Ok(result)
    }
}
