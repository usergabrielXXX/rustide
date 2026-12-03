use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;

use serde_json::{Value, json};

use crate::process::OutputKind;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchConfig {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StackFrame {
    pub id: i64,
    pub name: String,
    pub path: Option<PathBuf>,
    /// Linha 1-based, como no DAP.
    pub line: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub type_name: Option<String>,
    /// Referência para expandir filhos; 0 quando não há filhos.
    pub reference: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScopeVariables {
    pub scope: String,
    pub variables: Vec<Variable>,
}

#[derive(Debug)]
pub enum DapUpdate {
    Status(String),
    Stopped {
        reason: String,
        frames: Vec<StackFrame>,
    },
    Frame {
        frame_id: i64,
        scopes: Vec<ScopeVariables>,
    },
    Variables {
        reference: i64,
        variables: Vec<Variable>,
    },
    Resumed,
    Output(OutputKind, String),
    Terminated(String),
    Error(String),
}

#[derive(Debug)]
enum DapEvent {
    Message(String),
    Error(String),
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DapState {
    Stopped,
    Starting,
    Running,
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RequestKind {
    Initialize,
    Launch,
    SetBreakpoints,
    ConfigurationDone,
    Threads,
    StackTrace {
        thread_id: i64,
    },
    Scopes {
        frame_id: i64,
    },
    Variables {
        frame_id: Option<i64>,
        scope: Option<usize>,
        reference: i64,
    },
    Continue,
    Next,
    StepIn,
    StepOut,
    Disconnect,
}

struct PendingScopes {
    names: Vec<String>,
    variables: Vec<Option<Vec<Variable>>>,
}

pub struct DapClient {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    events: Option<Receiver<DapEvent>>,
    state: DapState,
    next_id: i64,
    pending: HashMap<i64, RequestKind>,
    launch: Option<LaunchConfig>,
    breakpoints: BTreeMap<PathBuf, Vec<u32>>,
    initialized: bool,
    thread_id: Option<i64>,
    frames: Vec<StackFrame>,
    scopes: HashMap<i64, PendingScopes>,
    status: String,
    adapter: String,
}

impl Default for DapClient {
    fn default() -> Self {
        Self {
            child: None,
            stdin: None,
            events: None,
            state: DapState::Stopped,
            next_id: 1,
            pending: HashMap::new(),
            launch: None,
            breakpoints: BTreeMap::new(),
            initialized: false,
            thread_id: None,
            frames: Vec::new(),
            scopes: HashMap::new(),
            status: "Depuração inativa".to_string(),
            adapter: String::new(),
        }
    }
}

impl Drop for DapClient {
    fn drop(&mut self) {
        self.stop();
    }
}

impl DapClient {
    pub fn is_running(&self) -> bool {
        !matches!(self.state, DapState::Stopped)
    }

    pub fn is_paused(&self) -> bool {
        self.state == DapState::Paused
    }

    pub fn status(&self) -> &str {
        &self.status
    }

    /// Inicia o adaptador (gdb, lldb-dap ou lldb-vscode) e envia `initialize`.
    pub fn launch(
        &mut self,
        config: LaunchConfig,
        breakpoints: BTreeMap<PathBuf, Vec<u32>>,
    ) -> Result<(), String> {
        self.stop();

        let (mut child, adapter) = spawn_adapter()?;
        let Some(stdin) = child.stdin.take() else {
            let _ = child.kill();
            return Err("adaptador DAP iniciou sem stdin".to_string());
        };
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            return Err("adaptador DAP iniciou sem stdout".to_string());
        };

        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || reader_loop(stdout, sender));

        self.child = Some(child);
        self.stdin = Some(stdin);
        self.events = Some(receiver);
        self.state = DapState::Starting;
        self.next_id = 1;
        self.launch = Some(config);
        self.breakpoints = breakpoints;
        self.initialized = false;
        self.thread_id = None;
        self.frames.clear();
        self.scopes.clear();
        self.status = format!("iniciando {adapter}...");
        self.adapter = adapter;

        self.request(
            RequestKind::Initialize,
            "initialize",
            json!({
                "clientID": "rustide",
                "clientName": "RustIDE",
                "adapterID": self.adapter,
                "pathFormat": "path",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "supportsVariableType": true,
                "supportsVariablePaging": false,
                "supportsRunInTerminalRequest": false
            }),
        );
        Ok(())
    }

    pub fn set_breakpoints(&mut self, breakpoints: BTreeMap<PathBuf, Vec<u32>>) {
        let previous = std::mem::replace(&mut self.breakpoints, breakpoints);
        if self.is_running() && self.initialized {
            let removed: Vec<PathBuf> = previous
                .keys()
                .filter(|path| !self.breakpoints.contains_key(*path))
                .cloned()
                .collect();
            for path in removed {
                self.send_breakpoints(&path, &[]);
            }
            self.sync_breakpoints();
        }
    }

    pub fn continue_execution(&mut self) {
        self.resume_request(RequestKind::Continue, "continue", json!({}));
    }

    pub fn next(&mut self) {
        self.resume_request(RequestKind::Next, "next", json!({}));
    }

    pub fn step_in(&mut self) {
        self.resume_request(RequestKind::StepIn, "stepIn", json!({}));
    }

    pub fn step_out(&mut self) {
        self.resume_request(RequestKind::StepOut, "stepOut", json!({}));
    }

    pub fn select_frame(&mut self, frame_id: i64) {
        if self.state == DapState::Paused {
            self.request_scopes(frame_id);
        }
    }

    pub fn request_variables(&mut self, reference: i64) {
        if reference == 0 {
            return;
        }
        self.request(
            RequestKind::Variables {
                frame_id: None,
                scope: None,
                reference,
            },
            "variables",
            json!({ "variablesReference": reference }),
        );
    }

    pub fn poll(&mut self) -> Vec<DapUpdate> {
        let mut updates = Vec::new();
        let mut messages = Vec::new();
        let mut fatal_error = None;
        let mut closed = false;

        if let Some(events) = &self.events {
            loop {
                match events.try_recv() {
                    Ok(DapEvent::Message(message)) => messages.push(message),
                    Ok(DapEvent::Error(err)) => {
                        fatal_error = Some(err);
                        break;
                    }
                    Ok(DapEvent::Closed) => {
                        closed = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        closed = true;
                        break;
                    }
                }
            }
        }

        for message in messages {
            match serde_json::from_str::<Value>(&message) {
                Ok(value) => self.handle_message(value, &mut updates),
                Err(err) => updates.push(DapUpdate::Error(format!("mensagem DAP inválida: {err}"))),
            }
        }

        if let Some(err) = fatal_error
            && self.is_running()
        {
            self.kill_child();
            self.state = DapState::Stopped;
            self.status = format!("depurador encerrado: {err}");
            updates.push(DapUpdate::Terminated(err));
        } else if closed && self.is_running() {
            self.kill_child();
            self.state = DapState::Stopped;
            self.status = "depurador encerrado".to_string();
            updates.push(DapUpdate::Terminated(
                "o processo do depurador terminou".to_string(),
            ));
        }

        updates
    }

    pub fn stop(&mut self) {
        if self.is_running() {
            self.request(RequestKind::Disconnect, "disconnect", json!({}));
        }
        self.kill_child();
        self.state = DapState::Stopped;
        self.stdin = None;
        self.events = None;
        self.pending.clear();
        self.launch = None;
        self.initialized = false;
        self.thread_id = None;
        self.frames.clear();
        self.scopes.clear();
        self.status = "Depuração inativa".to_string();
        self.adapter.clear();
    }

    fn kill_child(&mut self) {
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
    }

    fn resume_request(&mut self, kind: RequestKind, method: &str, mut params: Value) {
        let Some(thread_id) = self.thread_id else {
            return;
        };
        if let Some(object) = params.as_object_mut() {
            object.insert("threadId".to_string(), json!(thread_id));
        }
        self.request(kind, method, params);
    }

    fn request(&mut self, kind: RequestKind, method: &str, params: Value) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, kind);
        self.write_message(&json!({
            "seq": id,
            "type": "request",
            "command": method,
            "arguments": params
        }));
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
            self.status = "falha ao escrever para o depurador".to_string();
        }
    }

    fn handle_message(&mut self, message: Value, updates: &mut Vec<DapUpdate>) {
        let message_type = message.get("type").and_then(Value::as_str);
        if message_type == Some("event")
            && let Some(event) = message.get("event").and_then(Value::as_str)
        {
            self.handle_event(event, &message, updates);
            return;
        }

        if message_type != Some("response") {
            return;
        }
        let Some(id) = message.get("request_seq").and_then(Value::as_i64) else {
            return;
        };
        let Some(kind) = self.pending.remove(&id) else {
            return;
        };

        let success = message
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !success {
            let text = message
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("erro desconhecido");
            updates.push(DapUpdate::Error(format!("depurador: {text}")));
            if matches!(kind, RequestKind::Initialize | RequestKind::Launch) {
                self.kill_child();
                self.stdin = None;
                self.events = None;
                self.pending.clear();
                self.status = format!("falha ao iniciar depuração: {text}");
                self.state = DapState::Stopped;
            }
            return;
        }

        let result = message.get("body").cloned().unwrap_or(Value::Null);
        match kind {
            RequestKind::Initialize => {
                let Some(config) = self.launch.clone() else {
                    return;
                };
                self.status = format!(
                    "iniciando {}...",
                    config
                        .program
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_else(|| config.program.display().to_string())
                );
                self.request(
                    RequestKind::Launch,
                    "launch",
                    json!({
                        "program": config.program.to_string_lossy(),
                        "args": config.args,
                        "cwd": config.cwd.to_string_lossy(),
                        "stopOnEntry": false,
                        "externalConsole": false
                    }),
                );
            }
            RequestKind::Launch => {
                self.status = "executando...".to_string();
                if self.state == DapState::Starting {
                    self.state = DapState::Running;
                }
            }
            RequestKind::SetBreakpoints => {}
            RequestKind::ConfigurationDone => {
                self.status = "executando...".to_string();
                if self.state != DapState::Paused {
                    self.state = DapState::Running;
                }
            }
            RequestKind::Threads => {
                let thread_id = parse_threads(&result).first().copied();
                if let Some(thread_id) = thread_id {
                    self.thread_id = Some(thread_id);
                    self.request_stack_trace(thread_id);
                } else {
                    updates.push(DapUpdate::Error(
                        "depurador não informou nenhuma thread".to_string(),
                    ));
                }
            }
            RequestKind::StackTrace { .. } => {
                self.frames = parse_stack_frames(&result);
                if let Some(frame) = self.frames.first() {
                    self.request_scopes(frame.id);
                }
                updates.push(DapUpdate::Stopped {
                    reason: self.status.clone(),
                    frames: self.frames.clone(),
                });
            }
            RequestKind::Scopes { frame_id } => {
                let scopes = parse_scopes(&result);
                let references: Vec<i64> = scopes.iter().map(|(_, reference)| *reference).collect();
                let names: Vec<String> = scopes.into_iter().map(|(name, _)| name).collect();
                let count = references.len();
                self.scopes.insert(
                    frame_id,
                    PendingScopes {
                        names,
                        variables: vec![None; count],
                    },
                );
                if count == 0 {
                    updates.push(DapUpdate::Frame {
                        frame_id,
                        scopes: Vec::new(),
                    });
                    self.scopes.remove(&frame_id);
                } else {
                    for (index, reference) in references.into_iter().enumerate() {
                        self.request(
                            RequestKind::Variables {
                                frame_id: Some(frame_id),
                                scope: Some(index),
                                reference,
                            },
                            "variables",
                            json!({ "variablesReference": reference }),
                        );
                    }
                }
            }
            RequestKind::Variables {
                frame_id: Some(frame_id),
                scope: Some(index),
                ..
            } => {
                let variables = parse_variables(&result);
                let Some(pending) = self.scopes.get_mut(&frame_id) else {
                    return;
                };
                if let Some(slot) = pending.variables.get_mut(index) {
                    *slot = Some(variables);
                }
                let complete = pending.variables.iter().all(Option::is_some);
                if complete {
                    let pending = self.scopes.remove(&frame_id).unwrap();
                    let scopes = pending
                        .names
                        .into_iter()
                        .zip(pending.variables)
                        .map(|(scope, variables)| ScopeVariables {
                            scope,
                            variables: variables.unwrap_or_default(),
                        })
                        .collect();
                    updates.push(DapUpdate::Frame { frame_id, scopes });
                }
            }
            RequestKind::Variables {
                frame_id: None,
                reference,
                ..
            } => {
                updates.push(DapUpdate::Variables {
                    reference,
                    variables: parse_variables(&result),
                });
            }
            RequestKind::Continue
            | RequestKind::Next
            | RequestKind::StepIn
            | RequestKind::StepOut => {
                self.state = DapState::Running;
                self.status = "executando...".to_string();
                updates.push(DapUpdate::Resumed);
            }
            RequestKind::Disconnect => {}
            RequestKind::Variables { .. } => {}
        }
    }

    fn handle_event(&mut self, event: &str, message: &Value, updates: &mut Vec<DapUpdate>) {
        match event {
            "initialized" => {
                self.initialized = true;
                self.sync_breakpoints();
                self.request(
                    RequestKind::ConfigurationDone,
                    "configurationDone",
                    json!({}),
                );
            }
            "stopped" => {
                let reason = message
                    .pointer("/body/reason")
                    .and_then(Value::as_str)
                    .unwrap_or("parado")
                    .to_string();
                let thread_id = message.pointer("/body/threadId").and_then(Value::as_i64);
                self.state = DapState::Paused;
                self.status = format!("parado: {reason}");
                if let Some(thread_id) = thread_id {
                    self.thread_id = Some(thread_id);
                    self.request_stack_trace(thread_id);
                } else {
                    self.request(RequestKind::Threads, "threads", json!({}));
                }
                updates.push(DapUpdate::Status(self.status.clone()));
            }
            "continued" => {
                self.state = DapState::Running;
                self.status = "executando...".to_string();
                updates.push(DapUpdate::Resumed);
            }
            "output" => {
                let output = message
                    .pointer("/body/output")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if output.is_empty() {
                    return;
                }
                let category = message
                    .pointer("/body/category")
                    .and_then(Value::as_str)
                    .unwrap_or("console");
                let kind = match category {
                    "stderr" => OutputKind::Stderr,
                    "stdout" | "console" => OutputKind::Stdout,
                    _ => OutputKind::Info,
                };
                updates.push(DapUpdate::Output(kind, output.to_string()));
            }
            "terminated" => {
                self.cleanup_after_exit();
                updates.push(DapUpdate::Terminated("programa encerrado".to_string()));
            }
            "exited" => {
                let code = message
                    .pointer("/body/exitCode")
                    .and_then(Value::as_i64)
                    .map(|code| format!("código de saída {code}"))
                    .unwrap_or_else(|| "programa encerrado".to_string());
                self.cleanup_after_exit();
                updates.push(DapUpdate::Terminated(code));
            }
            "thread" | "breakpoint" | "module" | "loadedSource" | "process" => {}
            _ => {}
        }
    }

    fn cleanup_after_exit(&mut self) {
        self.kill_child();
        self.stdin = None;
        self.events = None;
        self.pending.clear();
        self.initialized = false;
        self.thread_id = None;
        self.frames.clear();
        self.scopes.clear();
        self.state = DapState::Stopped;
        self.status = "Depuração encerrada".to_string();
    }

    fn request_stack_trace(&mut self, thread_id: i64) {
        self.request(
            RequestKind::StackTrace { thread_id },
            "stackTrace",
            json!({
                "threadId": thread_id,
                "startFrame": 0,
                "levels": 24
            }),
        );
    }

    fn request_scopes(&mut self, frame_id: i64) {
        self.request(
            RequestKind::Scopes { frame_id },
            "scopes",
            json!({ "frameId": frame_id }),
        );
    }

    fn sync_breakpoints(&mut self) {
        let sources: Vec<(PathBuf, Vec<u32>)> = self
            .breakpoints
            .iter()
            .map(|(path, lines)| (path.clone(), lines.clone()))
            .collect();
        for (path, lines) in sources {
            self.send_breakpoints(&path, &lines);
        }
    }

    fn send_breakpoints(&mut self, path: &Path, lines: &[u32]) {
        let breakpoints: Vec<Value> = lines.iter().map(|line| json!({ "line": line })).collect();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        self.request(
            RequestKind::SetBreakpoints,
            "setBreakpoints",
            json!({
                "source": {
                    "name": name,
                    "path": path.to_string_lossy()
                },
                "breakpoints": breakpoints,
                "sourceModified": false
            }),
        );
    }
}

fn spawn_adapter() -> Result<(Child, String), String> {
    let candidates: [(&str, &[&str]); 3] = [
        ("gdb", &["--interpreter=dap", "--quiet"]),
        ("lldb-dap", &[]),
        ("lldb-vscode", &[]),
    ];
    let mut last_error = String::new();

    for (program, args) in candidates {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        command.process_group(0);

        match command.spawn() {
            Ok(child) => return Ok((child, program.to_string())),
            Err(err) => last_error = format!("{program}: {err}"),
        }
    }

    Err(format!(
        "não foi possível iniciar um adaptador DAP (gdb, lldb-dap ou lldb-vscode): {last_error}"
    ))
}

fn reader_loop(stdout: ChildStdout, sender: Sender<DapEvent>) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_message(&mut reader) {
            Ok(Some(body)) => {
                if sender.send(DapEvent::Message(body)).is_err() {
                    break;
                }
            }
            Ok(None) => {
                let _ = sender.send(DapEvent::Closed);
                break;
            }
            Err(err) => {
                let _ = sender.send(DapEvent::Error(format!("falha ao ler DAP: {err}")));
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

fn parse_threads(value: &Value) -> Vec<i64> {
    value
        .get("threads")
        .and_then(Value::as_array)
        .map(|threads| {
            threads
                .iter()
                .filter_map(|thread| thread.get("id").and_then(Value::as_i64))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_stack_frames(value: &Value) -> Vec<StackFrame> {
    value
        .get("stackFrames")
        .and_then(Value::as_array)
        .map(|frames| {
            frames
                .iter()
                .filter_map(|frame| {
                    let id = frame.get("id").and_then(Value::as_i64)?;
                    let name = frame
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_string();
                    let path = frame
                        .pointer("/source/path")
                        .and_then(Value::as_str)
                        .filter(|path| !path.is_empty())
                        .map(PathBuf::from);
                    let line = frame
                        .get("line")
                        .and_then(Value::as_u64)
                        .and_then(|line| u32::try_from(line).ok())
                        .unwrap_or(1);
                    Some(StackFrame {
                        id,
                        name,
                        path,
                        line,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_scopes(value: &Value) -> Vec<(String, i64)> {
    value
        .get("scopes")
        .and_then(Value::as_array)
        .map(|scopes| {
            scopes
                .iter()
                .filter_map(|scope| {
                    let name = scope.get("name").and_then(Value::as_str)?;
                    let reference = scope
                        .get("variablesReference")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    Some((name.to_string(), reference))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_variables(value: &Value) -> Vec<Variable> {
    value
        .get("variables")
        .and_then(Value::as_array)
        .map(|variables| {
            variables
                .iter()
                .filter_map(|variable| {
                    let name = variable.get("name").and_then(Value::as_str)?;
                    let value = variable
                        .get("value")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let type_name = variable
                        .get("type")
                        .and_then(Value::as_str)
                        .filter(|name| !name.is_empty())
                        .map(str::to_string);
                    let reference = variable
                        .get("variablesReference")
                        .and_then(Value::as_i64)
                        .unwrap_or(0);
                    Some(Variable {
                        name: name.to_string(),
                        value,
                        type_name,
                        reference,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Divide argumentos de linha de comando respeitando aspas simples e duplas.
pub fn split_arguments(input: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut has_content = false;

    for ch in input.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            has_content = true;
            continue;
        }
        if ch == '\\' && quote != Some('\'') {
            escaped = true;
            continue;
        }
        if let Some(active) = quote {
            if ch == active {
                quote = None;
            } else {
                current.push(ch);
            }
            has_content = true;
            continue;
        }
        match ch {
            '\'' | '"' => {
                quote = Some(ch);
                has_content = true;
            }
            ch if ch.is_whitespace() => {
                if has_content {
                    args.push(std::mem::take(&mut current));
                    has_content = false;
                }
            }
            _ => {
                current.push(ch);
                has_content = true;
            }
        }
    }
    if escaped {
        current.push('\\');
    }
    if has_content {
        args.push(current);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn reads_content_length_frames() {
        let data = b"Content-Length: 9\r\n\r\n{\"seq\":1}";
        let mut reader = Cursor::new(data.to_vec());
        assert_eq!(
            read_message(&mut reader).unwrap().as_deref(),
            Some("{\"seq\":1}")
        );
        assert_eq!(read_message(&mut reader).unwrap(), None);
    }

    #[test]
    fn parses_stack_frames_with_source() {
        let value = json!({
            "stackFrames": [
                {
                    "id": 7,
                    "name": "main",
                    "source": { "path": "/tmp/main.cpp" },
                    "line": 12
                },
                {
                    "id": 8,
                    "name": "printf"
                }
            ]
        });
        let frames = parse_stack_frames(&value);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].id, 7);
        assert_eq!(frames[0].name, "main");
        assert_eq!(frames[0].path, Some(PathBuf::from("/tmp/main.cpp")));
        assert_eq!(frames[0].line, 12);
        assert_eq!(frames[1].path, None);
        assert_eq!(frames[1].line, 1);
    }

    #[test]
    fn parses_scopes_and_variables() {
        let scopes = parse_scopes(&json!({
            "scopes": [
                { "name": "Locals", "variablesReference": 1001 },
                { "name": "Globals", "variablesReference": 1002 }
            ]
        }));
        assert_eq!(
            scopes,
            vec![("Locals".to_string(), 1001), ("Globals".to_string(), 1002)]
        );

        let variables = parse_variables(&json!({
            "variables": [
                { "name": "x", "value": "42", "type": "int", "variablesReference": 0 },
                { "name": "p", "value": "{...}", "type": "Ponto", "variablesReference": 99 },
                { "name": "sem_tipo", "value": "1" }
            ]
        }));
        assert_eq!(variables.len(), 3);
        assert_eq!(variables[0].name, "x");
        assert_eq!(variables[0].value, "42");
        assert_eq!(variables[0].type_name.as_deref(), Some("int"));
        assert_eq!(variables[1].reference, 99);
        assert_eq!(variables[2].type_name, None);
    }

    #[test]
    fn parses_threads() {
        let threads = parse_threads(&json!({
            "threads": [{ "id": 1, "name": "main" }, { "id": 2 }]
        }));
        assert_eq!(threads, vec![1, 2]);
    }

    #[test]
    fn splits_arguments_with_quotes() {
        assert_eq!(
            split_arguments("10 20"),
            vec!["10".to_string(), "20".to_string()]
        );
        assert_eq!(
            split_arguments("'a b' \"c d\" e"),
            vec!["a b".to_string(), "c d".to_string(), "e".to_string()]
        );
        assert_eq!(split_arguments("a\\ b"), vec!["a b".to_string()]);
        assert_eq!(split_arguments("   "), Vec::<String>::new());
    }

    #[test]
    #[ignore = "requer gdb e cc instalados"]
    fn gdb_stops_steps_and_reads_variables() {
        use std::fs;
        use std::time::{Duration, Instant};

        let dir = std::env::temp_dir().join(format!(
            "rustide-dap-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("main.c");
        fs::write(
            &source,
            "#include <stdio.h>\nint main(void) {\n    int x = 41;\n    x = x + 1;\n    printf(\"%d\\n\", x);\n    return 0;\n}\n",
        )
        .unwrap();
        let program = dir.join("main");
        let compile = Command::new("cc")
            .args(["-g", "-O0"])
            .arg(&source)
            .arg("-o")
            .arg(&program)
            .status()
            .unwrap();
        assert!(compile.success());

        let mut breakpoints = BTreeMap::new();
        breakpoints.insert(source.clone(), vec![4]);

        let mut client = DapClient::default();
        client
            .launch(
                LaunchConfig {
                    program,
                    args: Vec::new(),
                    cwd: dir.clone(),
                },
                breakpoints,
            )
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(20);
        let mut stopped = false;
        let mut stepped = false;
        let mut saw_x = false;
        let mut last_error = None;

        while Instant::now() < deadline && !saw_x {
            for update in client.poll() {
                match update {
                    DapUpdate::Stopped { frames, .. } => {
                        stopped = true;
                        assert!(!frames.is_empty(), "pilha vazia ao parar");
                    }
                    DapUpdate::Frame { scopes, .. } => {
                        if !stepped {
                            stepped = true;
                            client.next();
                        } else {
                            for scope in &scopes {
                                for variable in &scope.variables {
                                    if variable.name == "x" {
                                        assert_eq!(variable.value, "42");
                                        saw_x = true;
                                    }
                                }
                            }
                        }
                    }
                    DapUpdate::Error(err) => last_error = Some(err),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        client.stop();
        let _ = fs::remove_dir_all(&dir);

        assert!(stopped, "o programa não parou no breakpoint");
        assert!(stepped, "não foi possível executar step");
        assert!(saw_x, "a variável x não foi inspecionada: {last_error:?}");
    }
}
