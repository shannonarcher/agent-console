//! The engine host owns the setting. Web processes and MCP clients both call
//! the same manager, even across web restarts.
use super::Manager;
use serde_json::{Value, json};
use std::path::{Component, Path, PathBuf};
use tokio::sync::oneshot;

const FILE: &str = "projects-dir.json";

pub(super) struct Projects {
    default: PathBuf,
    selected: Option<PathBuf>,
    saving: bool,
}

impl Projects {
    pub fn load(state: &Path, default: PathBuf) -> Self {
        // Keep the selection even when its drive is temporarily offline.
        let selected = std::fs::read(state.join(FILE))
            .ok()
            .and_then(|data| serde_json::from_slice::<PathBuf>(&data).ok())
            .filter(|p| valid_path(p).is_ok());
        Self { default, selected, saving: false }
    }

    pub fn path(&self) -> &Path {
        self.selected.as_deref().unwrap_or(&self.default)
    }

    pub fn info(&self) -> Value {
        json!({"projects_dir": self.path(), "default": self.default, "overridden": self.selected.is_some()})
    }

    fn save(&mut self, state: &Path, selected: Option<PathBuf>) -> std::io::Result<()> {
        let file = state.join(FILE);
        if let Some(path) = &selected {
            let mut temp = tempfile::NamedTempFile::new_in(state)?;
            serde_json::to_writer(&mut temp, path)?;
            temp.as_file().sync_all()?;
            temp.persist(file)?;
        } else if let Err(e) = std::fs::remove_file(file) {
            if e.kind() != std::io::ErrorKind::NotFound {
                return Err(e);
            }
        }
        self.selected = selected;
        Ok(())
    }
}

fn valid_path(path: &Path) -> Result<(), String> {
    let raw = path.to_str().ok_or("Invalid folder name")?;
    if raw.is_empty() || raw.trim() != raw || raw.chars().any(char::is_control) || !path.is_absolute() {
        return Err("Enter an absolute folder path without surrounding spaces or control characters.".into());
    }
    if path.components().any(|part| part == Component::ParentDir) {
        return Err("Use a full folder path without '..'.".into());
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_))) {
            return Err(r"Use a drive path such as F:\Projects. Network and device paths are unsupported.".into());
        }
        for part in raw[2..].split(['/', '\\']) {
            let stem = part.split('.').next().unwrap().trim_end().to_ascii_uppercase();
            if part.ends_with([' ', '.'])
                || part.contains(['<', '>', ':', '"', '|', '?', '*'])
                || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
                || matches!(stem.as_bytes(), [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9'])
            {
                return Err(format!("Invalid Windows folder name: {part}"));
            }
        }
    }
    Ok(())
}

fn check_folder(path: &Path) -> Result<(), String> {
    valid_path(path)?;
    let check = || -> std::io::Result<()> {
        std::fs::create_dir_all(path)?;
        std::fs::read_dir(path)?;
        // Exercise both creating a project directory and writing inside it.
        let probe = tempfile::tempdir_in(path)?;
        std::fs::write(probe.path().join("check"), b"")?;
        probe.close()
    };
    check().map_err(|e| format!("Cannot create or use {} as a writable projects folder: {e}", path.display()))
}

impl Manager {
    pub(super) fn set_projects_dir(
        &mut self,
        caller: Option<&str>,
        args: Value,
        reply: oneshot::Sender<Result<Value, String>>,
    ) {
        if caller.is_some_and(|id| {
            !self.store.get(id).is_some_and(|n| n.parent.is_none() && !n.readonly && !n.archived && n.routine.is_none())
        }) {
            let _ = reply.send(Err("Only top-level agents can change the projects folder.".into()));
            return;
        }
        let selected = match (args.get("path"), args.get("reset")) {
            (Some(Value::String(s)), None | Some(Value::Bool(false))) => Some(PathBuf::from(s)),
            (None, Some(Value::Bool(true))) => None,
            _ => {
                let _ = reply.send(Err("Supply an absolute path or reset=true.".into()));
                return;
            }
        };
        if self.projects.saving {
            let _ = reply.send(Err("Another projects folder change is in progress. Try again.".into()));
            return;
        }
        self.projects.saving = true;
        let path = selected.clone().unwrap_or_else(|| self.projects.default.clone());
        let tx = self.job_tx.clone();
        tokio::task::spawn_blocking(move || {
            let checked = check_folder(&path);
            let _ = tx.send(Box::new(move |manager| {
                manager.projects.saving = false;
                let result = checked.and_then(|()| {
                    if manager.store.tree.upgrade.is_some() {
                        return Err("Upgrade in progress".into());
                    }
                    manager
                        .projects
                        .save(&manager.state_dir, selected)
                        .map_err(|e| format!("Could not save the projects folder: {e}"))?;
                    manager.emit(manager.hello());
                    Ok(manager.projects.info())
                });
                let _ = reply.send(result);
            }));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_checks_and_atomic_save() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("my projects");
        check_folder(&folder).unwrap();
        assert_eq!(folder.read_dir().unwrap().count(), 0);
        assert!(check_folder(&folder.join("../other")).is_err());
        assert!(check_folder(Path::new("relative")).is_err());
        #[cfg(windows)]
        for bad in [
            r"C:relative",
            r"\rooted",
            r"\\server\share",
            r"\\?\C:\device",
            r"F:\con.txt",
            r"C:\dir.",
            r"C:\a:b",
            r"Z:\bad*",
        ] {
            assert!(valid_path(Path::new(bad)).is_err(), "{bad}");
        }
        let default = tmp.path().join("default");
        let mut setting = Projects::load(tmp.path(), default.clone());
        setting.save(tmp.path(), Some(folder.clone())).unwrap();
        assert!(setting.save(&tmp.path().join(FILE), Some(default.clone())).is_err());
        assert_eq!(setting.path(), folder);
        let mut loaded = Projects::load(tmp.path(), default.clone());
        assert_eq!(loaded.path(), folder);
        loaded.save(tmp.path(), None).unwrap();
        assert_eq!(Projects::load(tmp.path(), default.clone()).path(), default);
    }
}
