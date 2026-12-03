use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plugin {
    pub name: String,
    pub description: String,
    pub command: String,
    pub source: PathBuf,
}

#[derive(Debug, Default)]
pub struct PluginLoad {
    pub plugins: Vec<Plugin>,
    pub warnings: Vec<String>,
}

pub fn load_plugins(workspace: Option<&Path>) -> PluginLoad {
    let mut load = PluginLoad::default();
    let mut dirs = Vec::new();

    if let Some(dir) = user_plugin_dir() {
        dirs.push(dir);
    }
    if let Some(workspace) = workspace {
        dirs.push(workspace.join("plugins"));
        dirs.push(workspace.join(".rustide").join("plugins"));
    }

    for dir in dirs {
        load_dir(&dir, &mut load);
    }

    load.plugins.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.source.cmp(&b.source))
    });
    load.plugins
        .dedup_by(|a, b| a.name == b.name && a.command == b.command);
    load
}

pub fn user_plugin_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })?;
    Some(base.join("rustide").join("plugins"))
}

fn load_dir(dir: &Path, load: &mut PluginLoad) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => {
            load.warnings
                .push(format!("Não foi possível ler {}: {err}", dir.display()));
            return;
        }
    };

    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("json"))
        .collect();
    files.sort();

    for path in files {
        match load_plugin_file(&path) {
            Ok(plugin) => load.plugins.push(plugin),
            Err(err) => load
                .warnings
                .push(format!("Plugin inválido {}: {err}", path.display())),
        }
    }
}

fn load_plugin_file(path: &Path) -> Result<Plugin, String> {
    let content = std::fs::read_to_string(path).map_err(|err| format!("erro ao ler: {err}"))?;
    let value: serde_json::Value =
        serde_json::from_str(&content).map_err(|err| format!("JSON inválido: {err}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "o manifest deve ser um objeto JSON".to_string())?;

    let name = obj
        .get("name")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "campo obrigatório `name` ausente ou vazio".to_string())?;
    let command = obj
        .get("command")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "campo obrigatório `command` ausente ou vazio".to_string())?;
    let description = obj
        .get("description")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();

    Ok(Plugin {
        name: name.to_string(),
        description,
        command: command.to_string(),
        source: path.to_path_buf(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "rustide-plugin-{name}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn loads_valid_plugin_manifest() {
        let dir = temp_dir("valid");
        let path = dir.join("hello.json");
        std::fs::write(
            &path,
            r#"{"name":"Hello","description":"d","command":"echo hi"}"#,
        )
        .unwrap();

        let plugin = load_plugin_file(&path).unwrap();
        assert_eq!(plugin.name, "Hello");
        assert_eq!(plugin.description, "d");
        assert_eq!(plugin.command, "echo hi");
        assert_eq!(plugin.source, path);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn rejects_invalid_manifest() {
        let dir = temp_dir("invalid");
        let path = dir.join("bad.json");
        std::fs::write(&path, r#"{"name":"x"}"#).unwrap();
        let err = load_plugin_file(&path).unwrap_err();
        assert!(err.contains("command"));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn load_dir_ignores_missing_and_reports_bad_json() {
        let dir = temp_dir("dir");
        std::fs::write(dir.join("ok.json"), r#"{"name":"Ok","command":"echo ok"}"#).unwrap();
        std::fs::write(dir.join("bad.json"), "not json").unwrap();
        std::fs::write(dir.join("note.txt"), "ignore").unwrap();

        let mut load = PluginLoad::default();
        load_dir(&dir, &mut load);
        assert_eq!(load.plugins.len(), 1);
        assert_eq!(load.plugins[0].name, "Ok");
        assert_eq!(load.warnings.len(), 1);
        assert!(load.warnings[0].contains("inválido"));

        let mut missing = PluginLoad::default();
        load_dir(&dir.join("missing"), &mut missing);
        assert!(missing.plugins.is_empty());
        assert!(missing.warnings.is_empty());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn example_plugin_can_be_loaded_and_executed() {
        use crate::process::{OutputKind, ProcessEvent, RunningProcess};
        use std::time::Duration;

        let dir = temp_dir("run");
        let manifest = dir.join("hello.json");
        std::fs::write(
            &manifest,
            r#"{
  "name": "Hello Plugin",
  "description": "Plugin de exemplo",
  "command": "echo plugin:${RUSTIDE_WORKSPACE}:${RUSTIDE_FILE}"
}"#,
        )
        .unwrap();

        let plugin = load_plugin_file(&manifest).unwrap();
        assert_eq!(plugin.name, "Hello Plugin");

        let process = RunningProcess::spawn_with_env(
            plugin.command.clone(),
            dir.clone(),
            vec![
                ("RUSTIDE_WORKSPACE".to_string(), "/ws".to_string()),
                ("RUSTIDE_FILE".to_string(), "/ws/main.c".to_string()),
            ],
        );

        let mut output = String::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut finished = false;
        while std::time::Instant::now() < deadline && !finished {
            match process.try_recv() {
                Ok(ProcessEvent::Output(OutputKind::Stdout, text)) => output.push_str(&text),
                Ok(ProcessEvent::Output(_, _)) => {}
                Ok(ProcessEvent::Finished(_)) | Ok(ProcessEvent::Failed(_)) => finished = true,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        }

        assert!(finished, "plugin não terminou");
        assert!(output.contains("plugin:/ws:/ws/main.c"));

        let _ = std::fs::remove_dir_all(dir);
    }
}
