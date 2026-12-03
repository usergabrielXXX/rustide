use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use serde_json::{Value, json};
use url::Url;

const MAX_COMPLETIONS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Information,
    Hint,
}

impl DiagnosticSeverity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "erro",
            Self::Warning => "aviso",
            Self::Information => "info",
            Self::Hint => "dica",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Linha 0-based, como no protocolo LSP.
    pub line: usize,
    /// Coluna em unidades UTF-16, como no protocolo LSP.
    pub character: usize,
    pub severity: DiagnosticSeverity,
    pub message: String,
    pub source: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub detail: String,
    pub insert_text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    /// Linha 0-based.
    pub line: usize,
    /// Coluna em unidades UTF-16.
    pub character: usize,
    pub path: PathBuf,
}

#[derive(Debug)]
pub enum LspUpdate {
    Completion(Vec<CompletionItem>),
    Definition(Vec<Location>),
    Error(String),
}

#[derive(Debug)]
enum LspEvent {
    Message(String),
    Error(String),
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestKind {
    Initialize,
    Completion,
    Definition,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LspState {
    Stopped,
    Initializing,
    Ready,
}

pub struct LspClient {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    events: Option<Receiver<LspEvent>>,
    state: LspState,
    next_id: i64,
    pending: HashMap<i64, RequestKind>,
    outbox: Vec<Value>,
    opened: HashSet<PathBuf>,
    versions: HashMap<PathBuf, i32>,
    diagnostics: BTreeMap<PathBuf, Vec<Diagnostic>>,
    status: String,
}

impl Default for LspClient {
    fn default() -> Self {
        Self {
            child: None,
            stdin: None,
            events: None,
            state: LspState::Stopped,
            next_id: 1,
            pending: HashMap::new(),
            outbox: Vec::new(),
            opened: HashSet::new(),
            versions: HashMap::new(),
            diagnostics: BTreeMap::new(),
            status: "LSP inativo".to_string(),
        }
    }
}

impl Drop for LspClient {
    fn drop(&mut self) {
        self.stop();
    }
}

impl LspClient {
    pub fn is_running(&self) -> bool {
        self.child.is_some()
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn diagnostics(&self) -> &BTreeMap<PathBuf, Vec<Diagnostic>> {
        &self.diagnostics
    }

    fn start(&mut self, root: PathBuf) -> Result<(), String> {
        self.stop();

        let mut command = Command::new("clangd");
        command
            .current_dir(&root)
            .arg("--log=error")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        command.process_group(0);

        let mut child = command
            .spawn()
            .map_err(|err| format!("não foi possível iniciar clangd: {err}"))?;

        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            return Err("clangd iniciou sem stdin".to_string());
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            return Err("clangd iniciou sem stdout".to_string());
        };

        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || reader_loop(stdout, sender));

        self.child = Some(child);
        self.stdin = Some(stdin);
        self.events = Some(receiver);
        self.state = LspState::Initializing;
        self.next_id = 1;
        self.pending.clear();
        self.outbox.clear();
        self.opened.clear();
        self.versions.clear();
        self.diagnostics.clear();
        self.status = "iniciando clangd...".to_string();

        let root_uri = path_to_uri(&root)
            .ok_or_else(|| format!("não foi possível converter o caminho {}", root.display()))?;
        let root_name = root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("workspace");
        let params = json!({
            "processId": std::process::id(),
            "rootUri": root_uri.as_str(),
            "capabilities": {
                "textDocument": {
                    "synchronization": { "dynamicRegistration": false },
                    "completion": {
                        "completionItem": {
                            "snippetSupport": false,
                            "documentationFormat": ["plaintext"]
                        }
                    },
                    "definition": { "linkSupport": true },
                    "publishDiagnostics": { "relatedInformation": false }
                },
                "workspace": { "workspaceFolders": true }
            },
            "workspaceFolders": [{
                "uri": root_uri.as_str(),
                "name": root_name
            }]
        });

        self.send_request_now(RequestKind::Initialize, "initialize", params);
        Ok(())
    }

    /// Garante que o clangd esteja rodando e sincroniza o documento.
    pub fn did_open(&mut self, root: &Path, path: &Path, text: &str) -> Option<String> {
        if !is_c_family(path) {
            return None;
        }
        if !self.is_running()
            && let Err(err) = self.start(root.to_path_buf())
        {
            self.status = err.clone();
            return Some(err);
        }

        if self.opened.insert(path.to_path_buf()) {
            self.versions.insert(path.to_path_buf(), 1);
            let uri = path_to_uri(path)?;
            self.notify(
                "textDocument/didOpen",
                json!({
                    "textDocument": {
                        "uri": uri.as_str(),
                        "languageId": language_id(path),
                        "version": 1,
                        "text": text
                    }
                }),
            );
        } else {
            self.did_change(path, text);
        }
        None
    }

    pub fn did_change(&mut self, path: &Path, text: &str) {
        if !self.opened.contains(path) {
            return;
        }
        let version = {
            let version = self.versions.entry(path.to_path_buf()).or_insert(1);
            *version += 1;
            *version
        };
        let Some(uri) = path_to_uri(path) else {
            return;
        };
        self.notify(
            "textDocument/didChange",
            json!({
                "textDocument": {
                    "uri": uri.as_str(),
                    "version": version
                },
                "contentChanges": [{ "text": text }]
            }),
        );
    }

    pub fn did_close(&mut self, path: &Path) {
        self.diagnostics.remove(path);
        if self.opened.remove(path) {
            self.versions.remove(path);
            let Some(uri) = path_to_uri(path) else {
                return;
            };
            self.notify(
                "textDocument/didClose",
                json!({ "textDocument": { "uri": uri.as_str() } }),
            );
        }
    }

    pub fn complete(&mut self, path: &Path, line: usize, character: usize) {
        if !self.opened.contains(path) {
            return;
        }
        let Some(uri) = path_to_uri(path) else {
            return;
        };
        self.request(
            RequestKind::Completion,
            "textDocument/completion",
            json!({
                "textDocument": { "uri": uri.as_str() },
                "position": { "line": line, "character": character },
                "context": { "triggerKind": 1 }
            }),
        );
    }

    pub fn definition(&mut self, path: &Path, line: usize, character: usize) {
        if !self.opened.contains(path) {
            return;
        }
        let Some(uri) = path_to_uri(path) else {
            return;
        };
        self.request(
            RequestKind::Definition,
            "textDocument/definition",
            json!({
                "textDocument": { "uri": uri.as_str() },
                "position": { "line": line, "character": character }
            }),
        );
    }

    pub fn poll(&mut self) -> Vec<LspUpdate> {
        let mut updates = Vec::new();
        let mut messages = Vec::new();
        let mut fatal_error = None;

        if let Some(events) = &self.events {
            loop {
                match events.try_recv() {
                    Ok(LspEvent::Message(message)) => messages.push(message),
                    Ok(LspEvent::Error(err)) => {
                        fatal_error = Some(err);
                        break;
                    }
                    Ok(LspEvent::Closed) => break,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => break,
                }
            }
        }

        for message in messages {
            match serde_json::from_str::<Value>(&message) {
                Ok(value) => self.handle_message(value, &mut updates),
                Err(err) => updates.push(LspUpdate::Error(format!("mensagem LSP inválida: {err}"))),
            }
        }

        if let Some(err) = fatal_error
            && self.child.is_some()
        {
            self.stop();
            self.status = format!("clangd encerrado: {err}");
            updates.push(LspUpdate::Error(err));
        }

        updates
    }

    pub fn stop(&mut self) {
        if matches!(self.state, LspState::Initializing | LspState::Ready) {
            self.write_message(&json!({
                "jsonrpc": "2.0",
                "method": "exit",
                "params": null
            }));
        }

        if let Some(mut child) = self.child.take() {
            #[cfg(unix)]
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGTERM);
            }
            let _ = child.kill();
            thread::spawn(move || {
                let _ = child.wait();
            });
        }

        self.stdin = None;
        self.events = None;
        self.state = LspState::Stopped;
        self.pending.clear();
        self.outbox.clear();
        self.opened.clear();
        self.versions.clear();
        self.diagnostics.clear();
        self.status = "LSP inativo".to_string();
    }

    fn request(&mut self, kind: RequestKind, method: &str, params: Value) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, kind);
        self.send_or_queue(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
    }

    fn send_request_now(&mut self, kind: RequestKind, method: &str, params: Value) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, kind);
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }));
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send_or_queue(json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params
        }));
    }

    fn send_or_queue(&mut self, message: Value) {
        match self.state {
            LspState::Ready => self.write_message(&message),
            LspState::Initializing => self.outbox.push(message),
            LspState::Stopped => {}
        }
    }

    fn flush_outbox(&mut self) {
        let messages = std::mem::take(&mut self.outbox);
        for message in messages {
            self.write_message(&message);
        }
    }

    fn write_message(&mut self, message: &Value) {
        let failed = {
            let Some(stdin) = self.stdin.as_mut() else {
                return;
            };
            let body = message.to_string();
            write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body)
                .and_then(|_| stdin.flush())
                .is_err()
        };
        if failed {
            self.status = "falha ao escrever para o clangd".to_string();
        }
    }

    fn handle_message(&mut self, message: Value, updates: &mut Vec<LspUpdate>) {
        if let Some(method) = message.get("method").and_then(Value::as_str) {
            if let Some(id) = message.get("id").cloned() {
                let result = if method == "workspace/configuration" {
                    json!([])
                } else {
                    Value::Null
                };
                self.write_message(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": result
                }));
            }

            match method {
                "textDocument/publishDiagnostics" => self.handle_diagnostics(&message),
                "window/showMessage" => {
                    if let Some(text) = message.pointer("/params/message").and_then(Value::as_str) {
                        let kind = message
                            .pointer("/params/type")
                            .and_then(Value::as_u64)
                            .unwrap_or(3);
                        if kind == 1 {
                            updates.push(LspUpdate::Error(text.to_string()));
                        }
                    }
                }
                "$/progress" => {
                    self.handle_progress(&message);
                }
                _ => {}
            }
            return;
        }

        let Some(id) = message.get("id").and_then(Value::as_i64) else {
            return;
        };
        let Some(kind) = self.pending.remove(&id) else {
            return;
        };

        if let Some(error) = message.get("error") {
            let text = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("erro desconhecido");
            updates.push(LspUpdate::Error(format!("clangd: {text}")));
            return;
        }

        let result = message.get("result").cloned().unwrap_or(Value::Null);
        match kind {
            RequestKind::Initialize => {
                self.write_message(&json!({
                    "jsonrpc": "2.0",
                    "method": "initialized",
                    "params": {}
                }));
                self.state = LspState::Ready;
                self.status = "clangd pronto".to_string();
                self.flush_outbox();
            }
            RequestKind::Completion => {
                updates.push(LspUpdate::Completion(parse_completions(&result)));
            }
            RequestKind::Definition => {
                updates.push(LspUpdate::Definition(parse_locations(&result)));
            }
        }
    }

    fn handle_diagnostics(&mut self, message: &Value) {
        let Some(uri) = message.pointer("/params/uri").and_then(Value::as_str) else {
            return;
        };
        let Some(path) = uri_to_path(uri) else {
            return;
        };
        let items = message
            .pointer("/params/diagnostics")
            .map(parse_diagnostics)
            .unwrap_or_default();
        self.diagnostics.insert(path, items);
    }

    fn handle_progress(&mut self, message: &Value) {
        let Some(value) = message.pointer("/params/value") else {
            return;
        };
        let kind = value.get("kind").and_then(Value::as_str).unwrap_or("");
        match kind {
            "end" => {
                self.status = "clangd pronto".to_string();
            }
            "begin" | "report" => {
                let title = value
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("indexando");
                if let Some(percentage) = value.get("percentage").and_then(Value::as_u64) {
                    self.status = format!("clangd: {title} {percentage}%");
                } else if let Some(text) = value.get("message").and_then(Value::as_str) {
                    self.status = format!("clangd: {text}");
                } else {
                    self.status = format!("clangd: {title}");
                }
            }
            _ => (),
        }
    }
}

fn reader_loop(stdout: ChildStdout, sender: Sender<LspEvent>) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_message(&mut reader) {
            Ok(Some(body)) => {
                if sender.send(LspEvent::Message(body)).is_err() {
                    break;
                }
            }
            Ok(None) => {
                let _ = sender.send(LspEvent::Closed);
                break;
            }
            Err(err) => {
                let _ = sender.send(LspEvent::Error(format!("falha ao ler LSP: {err}")));
                break;
            }
        }
    }
}

fn read_message(reader: &mut impl BufRead) -> std::io::Result<Option<String>> {
    let mut content_length = None;
    loop {
        let mut line = String::new();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Ok(None);
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse::<usize>().ok();
        }
    }

    let Some(length) = content_length else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "cabeçalho Content-Length ausente",
        ));
    };

    let mut buffer = vec![0u8; length];
    reader.read_exact(&mut buffer)?;
    Ok(Some(String::from_utf8_lossy(&buffer).to_string()))
}

fn path_to_uri(path: &Path) -> Option<Url> {
    Url::from_file_path(path).ok()
}

fn uri_to_path(uri: &str) -> Option<PathBuf> {
    Url::parse(uri).ok()?.to_file_path().ok()
}

pub fn is_c_family(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| extension.to_ascii_lowercase())
            .as_deref(),
        Some("c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "hh" | "hxx" | "ipp" | "inl")
    )
}

fn language_id(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
        .as_deref()
    {
        Some("c") => "c",
        _ => "cpp",
    }
}

fn parse_diagnostics(value: &Value) -> Vec<Diagnostic> {
    value
        .as_array()
        .map(|items| items.iter().filter_map(parse_diagnostic).collect())
        .unwrap_or_default()
}

fn parse_diagnostic(value: &Value) -> Option<Diagnostic> {
    let (line, character) = parse_range_start(value.get("range")?)?;
    let severity = match value.get("severity").and_then(Value::as_u64) {
        Some(1) => DiagnosticSeverity::Error,
        Some(2) => DiagnosticSeverity::Warning,
        Some(3) => DiagnosticSeverity::Information,
        _ => DiagnosticSeverity::Hint,
    };
    Some(Diagnostic {
        line,
        character,
        severity,
        message: value.get("message")?.as_str()?.to_string(),
        source: value
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("clangd")
            .to_string(),
    })
}

fn parse_completions(result: &Value) -> Vec<CompletionItem> {
    let items: Vec<&Value> = if let Some(items) = result.as_array() {
        items.iter().collect()
    } else if let Some(items) = result.get("items").and_then(Value::as_array) {
        items.iter().collect()
    } else {
        Vec::new()
    };

    items
        .into_iter()
        .filter_map(|item| {
            let label = item.get("label")?.as_str()?.to_string();
            let insert_text = item
                .pointer("/textEdit/newText")
                .and_then(Value::as_str)
                .or_else(|| item.get("insertText").and_then(Value::as_str))
                .map(str::to_string)
                .unwrap_or_else(|| label.clone());
            let detail = item
                .get("detail")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            Some(CompletionItem {
                label,
                detail,
                insert_text,
            })
        })
        .take(MAX_COMPLETIONS)
        .collect()
}

fn parse_locations(result: &Value) -> Vec<Location> {
    let values: Vec<&Value> = if let Some(items) = result.as_array() {
        items.iter().collect()
    } else if result.is_null() {
        Vec::new()
    } else {
        vec![result]
    };

    let mut locations = Vec::new();
    for value in values {
        let (uri, range) = if let Some(uri) = value.get("uri").and_then(Value::as_str) {
            (uri, value.get("range"))
        } else if let Some(uri) = value.get("targetUri").and_then(Value::as_str) {
            (
                uri,
                value
                    .get("targetSelectionRange")
                    .or_else(|| value.get("targetRange")),
            )
        } else {
            continue;
        };

        let Some(path) = uri_to_path(uri) else {
            continue;
        };
        let Some(range) = range else {
            continue;
        };
        let Some((line, character)) = parse_range_start(range) else {
            continue;
        };
        locations.push(Location {
            line,
            character,
            path,
        });
    }
    locations
}

fn parse_range_start(range: &Value) -> Option<(usize, usize)> {
    let line = range.pointer("/start/line")?.as_u64()? as usize;
    let character = range.pointer("/start/character")?.as_u64()? as usize;
    Some((line, character))
}

/// Converte (linha, coluna UTF-16) do LSP para índice de caracteres.
pub fn position_to_char_index(text: &str, line: usize, character: usize) -> usize {
    let mut current_line = 0usize;
    let mut current_character = 0usize;
    for (index, ch) in text.chars().enumerate() {
        if current_line == line && current_character >= character {
            return index;
        }
        if ch == '\n' {
            current_line += 1;
            current_character = 0;
        } else {
            current_character += ch.len_utf16();
        }
    }
    text.chars().count()
}

/// Converte índice de caracteres para (linha, coluna UTF-16) do LSP.
pub fn char_index_to_position(text: &str, char_index: usize) -> (usize, usize) {
    let mut line = 0usize;
    let mut character = 0usize;
    for (index, ch) in text.chars().enumerate() {
        if index >= char_index {
            break;
        }
        if ch == '\n' {
            line += 1;
            character = 0;
        } else {
            character += ch.len_utf16();
        }
    }
    (line, character)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn reads_content_length_frames() {
        let body = r#"{"jsonrpc":"2.0","id":1,"result":null}"#;
        let input = format!("Content-Length: {}\r\n\r\n{}", body.len(), body);
        let mut cursor = std::io::Cursor::new(input.into_bytes());

        assert_eq!(read_message(&mut cursor).unwrap().as_deref(), Some(body));
        assert_eq!(read_message(&mut cursor).unwrap(), None);
    }

    #[test]
    fn file_uri_roundtrip() {
        let path = PathBuf::from("/tmp/projeto com espaço/ü.cpp");
        let uri = path_to_uri(&path).unwrap();
        assert!(uri.as_str().starts_with("file://"));
        assert_eq!(uri_to_path(uri.as_str()).unwrap(), path);
    }

    #[test]
    fn converts_utf16_positions() {
        let text = "a😀b\nçd";
        assert_eq!(char_index_to_position(text, 0), (0, 0));
        assert_eq!(char_index_to_position(text, 1), (0, 1));
        assert_eq!(char_index_to_position(text, 2), (0, 3));
        assert_eq!(char_index_to_position(text, 3), (0, 4));
        assert_eq!(char_index_to_position(text, 4), (1, 0));
        assert_eq!(char_index_to_position(text, 5), (1, 1));
        assert_eq!(char_index_to_position(text, 6), (1, 2));

        assert_eq!(position_to_char_index(text, 0, 3), 2);
        assert_eq!(position_to_char_index(text, 1, 1), 5);
        assert_eq!(position_to_char_index(text, 9, 0), 6);
    }

    #[test]
    fn parses_diagnostics() {
        let value = json!([{
            "range": { "start": { "line": 2, "character": 4 } },
            "severity": 1,
            "message": "uso de identificador não declarado",
            "source": "clang"
        }]);
        let items = parse_diagnostics(&value);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].line, 2);
        assert_eq!(items[0].character, 4);
        assert_eq!(items[0].severity, DiagnosticSeverity::Error);
        assert_eq!(items[0].source, "clang");
    }

    #[test]
    fn parses_completions() {
        let value = json!({
            "items": [
                { "label": "foo", "detail": "int foo()", "insertText": "foo" },
                { "label": "bar", "textEdit": { "newText": "bar()" } },
                { "label": "sem_insert" }
            ]
        });
        let items = parse_completions(&value);
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].label, "foo");
        assert_eq!(items[0].insert_text, "foo");
        assert_eq!(items[1].insert_text, "bar()");
        assert_eq!(items[2].insert_text, "sem_insert");
    }

    #[test]
    fn parses_locations_and_links() {
        let value = json!([
            {
                "uri": "file:///tmp/a.cpp",
                "range": { "start": { "line": 3, "character": 2 } }
            },
            {
                "targetUri": "file:///tmp/b.cpp",
                "targetSelectionRange": { "start": { "line": 1, "character": 0 } }
            }
        ]);
        let locations = parse_locations(&value);
        assert_eq!(locations.len(), 2);
        assert_eq!(locations[0].path, PathBuf::from("/tmp/a.cpp"));
        assert_eq!((locations[0].line, locations[0].character), (3, 2));
        assert_eq!(locations[1].path, PathBuf::from("/tmp/b.cpp"));
        assert_eq!(parse_locations(&Value::Null).len(), 0);
    }

    #[test]
    fn identifies_c_family_files() {
        assert!(is_c_family(Path::new("/tmp/a.cpp")));
        assert!(is_c_family(Path::new("/tmp/a.C")));
        assert!(is_c_family(Path::new("/tmp/a.hxx")));
        assert!(!is_c_family(Path::new("/tmp/a.rs")));
        assert!(!is_c_family(Path::new("/tmp/a.txt")));
    }

    #[test]
    #[ignore = "requer clangd instalado no PATH"]
    fn clangd_publishes_diagnostics() {
        let dir = std::env::temp_dir().join(format!(
            "rustide-lsp-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("main.cpp");
        let source = "int main() { return variavel_inexistente; }\n";
        std::fs::write(&file, source).unwrap();

        let mut client = LspClient::default();
        assert!(client.did_open(&dir, &file, source).is_none());

        let mut found = false;
        for _ in 0..100 {
            let _ = client.poll();
            if client.diagnostics().values().any(|items| !items.is_empty()) {
                found = true;
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }

        client.stop();
        let _ = std::fs::remove_dir_all(dir);
        assert!(found, "clangd não publicou diagnósticos dentro do prazo");
    }

    fn wait_for_update(
        client: &mut LspClient,
        timeout: Duration,
        mut predicate: impl FnMut(&LspUpdate) -> bool,
    ) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < deadline {
            for update in client.poll() {
                if predicate(&update) {
                    return true;
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        false
    }

    #[test]
    #[ignore = "requer clangd instalado no PATH"]
    fn clangd_completes_and_resolves_definition() {
        let dir = std::env::temp_dir().join(format!(
            "rustide-lsp-proj-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("foo.h"), "#pragma once\nint soma(int a, int b);\n").unwrap();
        std::fs::write(
            dir.join("foo.cpp"),
            "#include \"foo.h\"\nint soma(int a, int b) { return a + b; }\n",
        )
        .unwrap();
        let main_file = dir.join("main.cpp");
        let source = "#include \"foo.h\"\n\nint main() {\n    int valor = soma(1, 2);\n    \n    return valor;\n}\n";
        std::fs::write(&main_file, source).unwrap();

        let mut client = LspClient::default();
        assert!(client.did_open(&dir, &main_file, source).is_none());

        // Linha 4 (0-based) é a linha em branco dentro de main: pede completion ali.
        client.complete(&main_file, 4, 4);
        let got_completion = wait_for_update(
            &mut client,
            Duration::from_secs(20),
            |update| matches!(update, LspUpdate::Completion(items) if !items.is_empty()),
        );

        // `soma` começa na coluna 16 da linha 3 (0-based).
        client.definition(&main_file, 3, 17);
        let got_definition = wait_for_update(
            &mut client,
            Duration::from_secs(20),
            |update| matches!(update, LspUpdate::Definition(items) if items.iter().any(|item| item.path.ends_with("foo.h"))),
        );

        client.stop();
        let _ = std::fs::remove_dir_all(dir);
        assert!(
            got_completion,
            "clangd não retornou completion dentro do prazo"
        );
        assert!(
            got_definition,
            "clangd não resolveu a definição de soma em foo.h"
        );
    }
}
