use std::io;
use std::path::{Path, PathBuf};

pub const MAX_HISTORY: usize = 50;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct PersistedState {
    pub last_folder: Option<PathBuf>,
    pub last_command: String,
    pub history: Vec<String>,
}

/// Caminho do arquivo de estado.
///
/// `RUSTIDE_STATE_PATH` tem prioridade e é útil para testes/instalações
/// portáveis. Sem ele, usa `$XDG_CONFIG_HOME/rustide/state.conf` ou
/// `~/.config/rustide/state.conf`.
pub fn state_file_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RUSTIDE_STATE_PATH") {
        if path.is_empty() {
            return None;
        }
        return Some(PathBuf::from(path));
    }

    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".config"))
        })?;

    Some(base.join("rustide").join("state.conf"))
}

pub fn load() -> PersistedState {
    match state_file_path() {
        Some(path) => load_from(&path),
        None => PersistedState::default(),
    }
}

pub fn load_from(path: &Path) -> PersistedState {
    match std::fs::read_to_string(path) {
        Ok(content) => parse(&content),
        Err(_) => PersistedState::default(),
    }
}

pub fn save(state: &PersistedState) -> io::Result<()> {
    match state_file_path() {
        Some(path) => save_to(&path, state),
        None => Ok(()),
    }
}

pub fn save_to(path: &Path, state: &PersistedState) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serialize(state))
}

pub fn serialize(state: &PersistedState) -> String {
    let mut out = String::from("version=1\n");
    if let Some(folder) = &state.last_folder {
        out.push_str("folder=");
        out.push_str(&escape(&folder.to_string_lossy()));
        out.push('\n');
    }
    out.push_str("command=");
    out.push_str(&escape(&state.last_command));
    out.push('\n');
    for item in &state.history {
        out.push_str("history=");
        out.push_str(&escape(item));
        out.push('\n');
    }
    out
}

pub fn parse(content: &str) -> PersistedState {
    let mut state = PersistedState::default();
    for line in content.lines() {
        if let Some(value) = line.strip_prefix("folder=") {
            let path = unescape(value);
            if !path.is_empty() {
                state.last_folder = Some(PathBuf::from(path));
            }
        } else if let Some(value) = line.strip_prefix("command=") {
            state.last_command = unescape(value);
        } else if let Some(value) = line.strip_prefix("history=") {
            let command = unescape(value);
            if !command.is_empty() && !state.history.iter().any(|item| item == &command) {
                state.history.push(command);
            }
        }
    }
    state.history.truncate(MAX_HISTORY);
    state
}

fn escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn unescape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serialize_and_parse_roundtrip() {
        let state = PersistedState {
            last_folder: Some(PathBuf::from("/tmp/projeto com espaço")),
            last_command: "cargo test -- --nocapture".to_string(),
            history: vec![
                "cargo test".to_string(),
                "echo \"linha 1\\nlinha 2\"".to_string(),
            ],
        };

        let parsed = parse(&serialize(&state));
        assert_eq!(parsed, state);
    }

    #[test]
    fn parse_ignores_unknown_and_empty_history() {
        let parsed = parse("version=1\nfoo=bar\nhistory=\nhistory=ls\nhistory=ls\n");
        assert_eq!(parsed.last_folder, None);
        assert_eq!(parsed.last_command, "");
        assert_eq!(parsed.history, vec!["ls".to_string()]);
    }

    #[test]
    fn save_and_load_file() {
        let dir = std::env::temp_dir().join(format!(
            "rustide-persist-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("nested").join("state.conf");

        let state = PersistedState {
            last_folder: Some(PathBuf::from("/tmp/x")),
            last_command: "ls".to_string(),
            history: vec!["ls".to_string(), "pwd".to_string()],
        };

        save_to(&path, &state).unwrap();
        assert_eq!(load_from(&path), state);

        let _ = std::fs::remove_dir_all(dir);
    }
}
