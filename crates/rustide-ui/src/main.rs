use eframe::egui;
use std::collections::VecDeque;
use std::fs;
use std::io::Read;
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Duration;

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 720.0]),
        ..Default::default()
    };

    eframe::run_native(
        "RustIDE",
        options,
        Box::new(|_cc| Ok(Box::new(RustIdeApp::default()))),
    )
}

const MAX_OUTPUT_BYTES: usize = 512 * 1024;
const MAX_OUTPUT_CHUNKS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputKind {
    Command,
    Stdout,
    Stderr,
    Info,
    Error,
}

struct OutputChunk {
    kind: OutputKind,
    text: String,
}

#[derive(Clone, Debug)]
enum PendingAction {
    OpenFile(PathBuf),
    PickFolder,
    CloseApp,
}

#[derive(Clone, Debug)]
struct FileNode {
    path: PathBuf,
    name: String,
    is_dir: bool,
    expanded: bool,
    loaded: bool,
    children: Vec<FileNode>,
}

#[derive(Default)]
struct RustIdeApp {
    workspace_dir: Option<PathBuf>,
    file_tree: Vec<FileNode>,
    selected_file: Option<PathBuf>,
    editor_text: String,
    dirty: bool,
    output: VecDeque<OutputChunk>,
    output_bytes: usize,
    command: String,
    process: Option<RunningProcess>,
    pending_action: Option<PendingAction>,
    close_confirmed: bool,
}

#[derive(Debug)]
struct ProcessExit {
    code: Option<i32>,
    signal: Option<i32>,
    stopped: bool,
}

#[derive(Debug)]
enum ProcessEvent {
    Output(OutputKind, String),
    Finished(ProcessExit),
    Failed(String),
}

struct RunningProcess {
    events: Receiver<ProcessEvent>,
    pid: Arc<AtomicU32>,
    stopping: Arc<AtomicBool>,
}

impl RunningProcess {
    fn spawn(command: String, cwd: PathBuf) -> Self {
        let (sender, events) = mpsc::channel();
        let pid = Arc::new(AtomicU32::new(0));
        let stopping = Arc::new(AtomicBool::new(false));
        let worker_pid = Arc::clone(&pid);
        let worker_stopping = Arc::clone(&stopping);

        thread::spawn(move || {
            let mut command_builder = Command::new("bash");
            command_builder
                .arg("-lc")
                .arg(&command)
                .current_dir(&cwd)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            // Cria um grupo de processos próprio para que "Parar" atinja também
            // os processos filhos disparados pelo shell.
            #[cfg(unix)]
            command_builder.process_group(0);

            let mut child = match command_builder.spawn() {
                Ok(child) => child,
                Err(err) => {
                    let _ = sender.send(ProcessEvent::Failed(err.to_string()));
                    let _ = sender.send(ProcessEvent::Finished(ProcessExit {
                        code: None,
                        signal: None,
                        stopped: false,
                    }));
                    return;
                }
            };

            worker_pid.store(child.id(), Ordering::SeqCst);
            if worker_stopping.load(Ordering::SeqCst) {
                signal_process_group(child.id(), libc::SIGTERM);
            }

            let readers: Vec<_> =
                [
                    child.stdout.take().map(|stdout| {
                        (Box::new(stdout) as Box<dyn Read + Send>, OutputKind::Stdout)
                    }),
                    child.stderr.take().map(|stderr| {
                        (Box::new(stderr) as Box<dyn Read + Send>, OutputKind::Stderr)
                    }),
                ]
                .into_iter()
                .flatten()
                .map(|(reader, kind)| spawn_reader(reader, sender.clone(), kind))
                .collect();

            let status = child.wait();
            worker_pid.store(0, Ordering::SeqCst);
            for reader in readers {
                let _ = reader.join();
            }

            let stopped = worker_stopping.load(Ordering::SeqCst);
            let exit = match status {
                Ok(status) => {
                    #[cfg(unix)]
                    let signal = {
                        use std::os::unix::process::ExitStatusExt;
                        status.signal()
                    };
                    #[cfg(not(unix))]
                    let signal = None;

                    ProcessExit {
                        code: status.code(),
                        signal,
                        stopped,
                    }
                }
                Err(err) => {
                    let _ = sender.send(ProcessEvent::Failed(err.to_string()));
                    ProcessExit {
                        code: None,
                        signal: None,
                        stopped,
                    }
                }
            };
            let _ = sender.send(ProcessEvent::Finished(exit));
        });

        Self {
            events,
            pid,
            stopping,
        }
    }

    fn stop(&self) {
        if self.stopping.swap(true, Ordering::SeqCst) {
            return;
        }

        let pid = self.pid.load(Ordering::SeqCst);
        if pid == 0 {
            return;
        }

        signal_process_group(pid, libc::SIGTERM);

        // Se o processo ignorar SIGTERM, força o encerramento após uma carência.
        let pid_shared = Arc::clone(&self.pid);
        let stopping = Arc::clone(&self.stopping);
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(2));
            if stopping.load(Ordering::SeqCst) && pid_shared.load(Ordering::SeqCst) == pid {
                signal_process_group(pid, libc::SIGKILL);
            }
        });
    }

    fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }
}

#[cfg(unix)]
fn signal_process_group(pid: u32, signal: i32) {
    // PID negativo envia o sinal para todo o grupo de processos.
    // SAFETY: `kill` apenas entrega um sinal; não acessa memória do processo.
    unsafe {
        libc::kill(-(pid as i32), signal);
    }
}

#[cfg(not(unix))]
fn signal_process_group(_pid: u32, _signal: i32) {}

fn read_dir_nodes(path: &std::path::Path) -> (Vec<FileNode>, Vec<String>) {
    let mut nodes = Vec::new();
    let mut errors = Vec::new();
    match fs::read_dir(path) {
        Ok(entries) => {
            for entry in entries {
                match entry {
                    Ok(entry) => {
                        let p = entry.path();
                        let is_dir = p.is_dir();
                        let name = p
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| p.display().to_string());
                        nodes.push(FileNode {
                            path: p,
                            name,
                            is_dir,
                            expanded: false,
                            loaded: !is_dir,
                            children: Vec::new(),
                        });
                    }
                    Err(err) => {
                        errors.push(format!("Erro ao ler entrada em {}: {err}", path.display()))
                    }
                }
            }
        }
        Err(err) => errors.push(format!("Erro ao ler pasta {}: {err}", path.display())),
    }
    nodes.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    (nodes, errors)
}

fn spawn_reader(
    mut reader: Box<dyn Read + Send>,
    sender: mpsc::Sender<ProcessEvent>,
    kind: OutputKind,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut buffer = [0_u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let text = String::from_utf8_lossy(&buffer[..read]).into_owned();
                    if sender.send(ProcessEvent::Output(kind, text)).is_err() {
                        break;
                    }
                }
            }
        }
    })
}

impl RustIdeApp {
    fn request_action(&mut self, action: PendingAction) {
        if self.dirty {
            self.pending_action = Some(action);
        } else {
            self.execute_action(action);
        }
    }

    fn execute_action(&mut self, action: PendingAction) {
        match action {
            PendingAction::OpenFile(path) => self.open_file_now(path),
            PendingAction::PickFolder => self.pick_and_load_folder(),
            PendingAction::CloseApp => {
                self.dirty = false;
                self.close_confirmed = true;
            }
        }
    }

    fn pick_and_load_folder(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.load_folder(path);
        }
    }

    fn open_folder(&mut self) {
        self.request_action(PendingAction::PickFolder);
    }

    fn load_folder(&mut self, path: PathBuf) {
        if let Some(process) = self.process.take() {
            process.stop();
        }

        self.clear_output();
        self.file_tree.clear();
        self.selected_file = None;
        self.editor_text.clear();
        self.dirty = false;
        self.pending_action = None;
        self.command.clear();

        let (nodes, errors) = read_dir_nodes(&path);
        self.file_tree = nodes;
        self.workspace_dir = Some(path);
        self.push_output(OutputKind::Info, "Pasta aberta.\n");
        for err in errors {
            self.push_output(OutputKind::Error, &format!("{err}\n"));
        }
    }

    fn request_open_file(&mut self, path: PathBuf) {
        if self.selected_file.as_ref() == Some(&path) {
            return;
        }
        self.request_action(PendingAction::OpenFile(path));
    }

    fn open_file_now(&mut self, path: PathBuf) {
        match fs::read_to_string(&path) {
            Ok(content) => {
                self.editor_text = content;
                self.selected_file = Some(path);
                self.dirty = false;
            }
            Err(err) => {
                self.push_output(
                    OutputKind::Error,
                    &format!("Erro ao abrir arquivo: {err}\n"),
                );
            }
        }
    }

    fn save_file(&mut self) -> bool {
        let Some(path) = self.selected_file.clone() else {
            self.push_output(
                OutputKind::Info,
                "Nenhum arquivo selecionado para salvar.\n",
            );
            return false;
        };

        match fs::write(&path, &self.editor_text) {
            Ok(()) => {
                self.dirty = false;
                self.push_output(OutputKind::Info, &format!("Salvo: {}\n", path.display()));
                true
            }
            Err(err) => {
                self.push_output(OutputKind::Error, &format!("Erro ao salvar: {err}\n"));
                false
            }
        }
    }

    fn run_command(&mut self) {
        if self.process.is_some() {
            return;
        }

        let command = self.command.trim().to_string();
        if command.is_empty() {
            return;
        }

        let cwd = self
            .workspace_dir
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        self.push_output(OutputKind::Command, &format!("$ {command}\n"));
        self.process = Some(RunningProcess::spawn(command, cwd));
    }

    fn poll_process(&mut self) {
        let mut events = Vec::new();
        let mut disconnected = false;

        if let Some(process) = &self.process {
            loop {
                match process.events.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        let mut finished = false;
        for event in events {
            match event {
                ProcessEvent::Output(kind, text) => self.push_output(kind, &text),
                ProcessEvent::Finished(exit) => {
                    finished = true;
                    let (kind, message) = if exit.stopped {
                        (
                            OutputKind::Info,
                            "[processo interrompido pelo usuário]".to_string(),
                        )
                    } else if let Some(code) = exit.code {
                        (
                            if code == 0 {
                                OutputKind::Info
                            } else {
                                OutputKind::Error
                            },
                            format!("[processo finalizado com código {code}]"),
                        )
                    } else if let Some(signal) = exit.signal {
                        (
                            OutputKind::Error,
                            format!("[processo finalizado por sinal {signal}]"),
                        )
                    } else {
                        (OutputKind::Info, "[processo finalizado]".to_string())
                    };
                    self.push_status_message(kind, &message);
                }
                ProcessEvent::Failed(message) => {
                    self.push_status_message(
                        OutputKind::Error,
                        &format!("Falha ao executar comando: {message}"),
                    );
                }
            }
        }

        if disconnected && !finished {
            self.push_status_message(OutputKind::Error, "Processo encerrado sem código de saída.");
        }

        if finished || disconnected {
            self.ensure_output_newline();
            self.process = None;
        }
    }

    fn render_file_nodes(
        ui: &mut egui::Ui,
        nodes: &mut [FileNode],
        selected: &Option<PathBuf>,
        errors: &mut Vec<String>,
    ) -> Option<PathBuf> {
        let mut clicked: Option<PathBuf> = None;

        for node in nodes {
            if node.is_dir {
                let header = egui::CollapsingHeader::new(&node.name)
                    .id_salt(node.path.to_string_lossy().to_string())
                    .show(ui, |ui| {
                        if !node.loaded {
                            let (children, load_errors) = read_dir_nodes(&node.path);
                            node.children = children;
                            node.loaded = true;
                            errors.extend(load_errors);
                        }
                        if let Some(path) =
                            Self::render_file_nodes(ui, &mut node.children, selected, errors)
                        {
                            clicked = Some(path);
                        }
                    });
                node.expanded = header.openness > 0.0;
            } else {
                let is_selected = selected.as_ref() == Some(&node.path);
                if ui.selectable_label(is_selected, &node.name).clicked() {
                    clicked = Some(node.path.clone());
                }
            }
        }

        clicked
    }

    fn show_pending_action_modal(&mut self, ctx: &egui::Context) {
        let Some(action) = self.pending_action.clone() else {
            return;
        };

        let modal = egui::Modal::new(egui::Id::unique("discard_changes_modal"));
        let response = modal.show(ctx, |ui| {
            ui.set_width(420.0);
            ui.heading("Alterações não salvas");
            ui.add_space(8.0);
            ui.label("O arquivo atual tem alterações não salvas. O que você deseja fazer?");
            ui.add_space(12.0);

            let mut chosen: Option<&str> = None;
            ui.horizontal(|ui| {
                if ui.button("Salvar").clicked() {
                    chosen = Some("save");
                }
                if ui.button("Descartar").clicked() {
                    chosen = Some("discard");
                }
                if ui.button("Cancelar").clicked() {
                    chosen = Some("cancel");
                }
            });
            chosen
        });

        let mut chosen = response.inner;
        if chosen.is_none() && response.backdrop_response.clicked() {
            chosen = Some("cancel");
        }

        match chosen {
            Some("save") => {
                if self.save_file() {
                    self.pending_action = None;
                    self.execute_action(action);
                }
            }
            Some("discard") => {
                self.dirty = false;
                self.pending_action = None;
                self.execute_action(action);
            }
            Some("cancel") => {
                self.pending_action = None;
            }
            _ => {}
        }
    }

    fn push_output(&mut self, kind: OutputKind, text: &str) {
        if text.is_empty() {
            return;
        }

        if let Some(last) = self.output.back_mut()
            && last.kind == kind
        {
            last.text.push_str(text);
            self.output_bytes += text.len();
            self.trim_output();
            return;
        }

        self.output.push_back(OutputChunk {
            kind,
            text: text.to_owned(),
        });
        self.output_bytes += text.len();
        self.trim_output();
    }

    fn push_status_message(&mut self, kind: OutputKind, message: &str) {
        self.ensure_output_newline();
        self.push_output(kind, message);
        self.ensure_output_newline();
    }

    fn ensure_output_newline(&mut self) {
        if let Some(last) = self.output.back_mut()
            && !last.text.ends_with('\n')
        {
            last.text.push('\n');
            self.output_bytes += 1;
        }
    }

    fn trim_output(&mut self) {
        while (self.output_bytes > MAX_OUTPUT_BYTES || self.output.len() > MAX_OUTPUT_CHUNKS)
            && self.output.len() > 1
        {
            if let Some(removed) = self.output.pop_front() {
                self.output_bytes = self.output_bytes.saturating_sub(removed.text.len());
            }
        }

        if self.output_bytes > MAX_OUTPUT_BYTES
            && let Some(last) = self.output.back_mut()
        {
            let mut excess = self.output_bytes - MAX_OUTPUT_BYTES;
            while excess < last.text.len() && !last.text.is_char_boundary(excess) {
                excess += 1;
            }
            if excess >= last.text.len() {
                last.text.clear();
                self.output_bytes = 0;
            } else {
                last.text.drain(..excess);
                self.output_bytes -= excess;
            }
        }
    }

    fn clear_output(&mut self) {
        self.output.clear();
        self.output_bytes = 0;
    }

    fn output_job(&self, ui: &egui::Ui) -> egui::text::LayoutJob {
        let font = egui::TextStyle::Monospace.resolve(ui.style());
        let visuals = ui.visuals();
        let mut job = egui::text::LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;

        for chunk in &self.output {
            let color = match chunk.kind {
                OutputKind::Command => egui::Color32::from_rgb(130, 170, 255),
                OutputKind::Stdout => visuals.text_color(),
                OutputKind::Stderr => egui::Color32::from_rgb(255, 120, 120),
                OutputKind::Info => visuals.weak_text_color(),
                OutputKind::Error => visuals.error_fg_color,
            };
            job.append(
                &chunk.text,
                0.0,
                egui::TextFormat::simple(font.clone(), color),
            );
        }

        job
    }
}

impl eframe::App for RustIdeApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_process();
        if self.process.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }

        if self.close_confirmed {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        if ctx.input(|i| i.viewport().close_requested()) && self.dirty {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.pending_action.is_none() {
                self.pending_action = Some(PendingAction::CloseApp);
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("menu_bar").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("Arquivo", |ui| {
                    if ui.button("Abrir pasta...").clicked() {
                        self.open_folder();
                        ui.close();
                    }
                    if ui.button("Salvar").clicked() {
                        self.save_file();
                        ui.close();
                    }
                });

                ui.menu_button("Ajuda", |ui| {
                    ui.label("RustIDE - protótipo inicial");
                });
            });
        });

        egui::Panel::bottom("output_panel")
            .resizable(true)
            .default_size(180.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.heading("Saída");
                    if ui.button("Limpar").clicked() {
                        self.clear_output();
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Comando:");
                    let run = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.command)
                                .desired_width(f32::INFINITY)
                                .hint_text("ex: cargo build, ./main, cmake --build build"),
                        )
                        .lost_focus()
                        && ui.input(|i| i.key_pressed(egui::Key::Enter));

                    let running = self.process.is_some();
                    if ui
                        .add_enabled(!running, egui::Button::new("Executar"))
                        .clicked()
                        || (run && !running)
                    {
                        self.run_command();
                    }
                    if let Some(process) = &self.process {
                        let stopping = process.is_stopping();
                        if ui
                            .add_enabled(!stopping, egui::Button::new("Parar"))
                            .clicked()
                        {
                            process.stop();
                        }
                        ui.spinner();
                        ui.label(if stopping {
                            "Parando..."
                        } else {
                            "Executando..."
                        });
                    }
                });

                let job = self.output_job(ui);
                egui::ScrollArea::both()
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.add(egui::Label::new(job).selectable(true).extend());
                    });
            });

        egui::Panel::left("file_tree")
            .resizable(true)
            .default_size(260.0)
            .show(ui, |ui| {
                ui.heading("Arquivos");
                if let Some(dir) = &self.workspace_dir {
                    ui.label(dir.display().to_string());
                    ui.separator();
                } else {
                    ui.label("Nenhuma pasta aberta.");
                }

                egui::ScrollArea::vertical().show(ui, |ui| {
                    let selected = self.selected_file.clone();
                    let mut errors = Vec::new();
                    if let Some(path) =
                        Self::render_file_nodes(ui, &mut self.file_tree, &selected, &mut errors)
                    {
                        self.request_open_file(path);
                    }
                    for err in errors {
                        self.push_output(OutputKind::Error, &format!("{err}\n"));
                    }
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            let title = match &self.selected_file {
                Some(path) => {
                    let mut title = path.display().to_string();
                    if self.dirty {
                        title.push_str(" [modificado]");
                    }
                    title
                }
                None => "Sem arquivo aberto".to_string(),
            };
            ui.heading(title);
            ui.separator();

            egui::ScrollArea::both().show(ui, |ui| {
                let response = ui.add(
                    egui::TextEdit::multiline(&mut self.editor_text)
                        .font(egui::TextStyle::Monospace)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(30),
                );
                if response.changed() && self.selected_file.is_some() {
                    self.dirty = true;
                }
            });
        });

        self.show_pending_action_modal(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::Instant;

    fn collect_until_finished(
        events: Receiver<ProcessEvent>,
        timeout: Duration,
    ) -> (String, ProcessExit) {
        let deadline = Instant::now() + timeout;
        let mut output = String::new();

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(remaining) {
                Ok(ProcessEvent::Output(_, text)) => output.push_str(&text),
                Ok(ProcessEvent::Finished(exit)) => return (output, exit),
                Ok(ProcessEvent::Failed(message)) => panic!("falha inesperada: {message}"),
                Err(RecvTimeoutError::Timeout) => panic!("tempo esgotado ao esperar o processo"),
                Err(RecvTimeoutError::Disconnected) => {
                    panic!("canal desconectado antes de Finished")
                }
            }
        }
    }

    #[test]
    fn streams_output_and_reports_exit_code() {
        let process = RunningProcess::spawn(
            "printf 'primeira\\n'; printf 'segunda\\n'; exit 7".to_string(),
            std::env::temp_dir(),
        );

        let (output, exit) = collect_until_finished(process.events, Duration::from_secs(10));

        assert_eq!(output, "primeira\nsegunda\n");
        assert_eq!(exit.code, Some(7));
        assert!(!exit.stopped);
    }

    #[test]
    fn streams_output_before_process_finishes() {
        let process = RunningProcess::spawn(
            "printf 'inicio\\n'; sleep 2; printf 'fim\\n'".to_string(),
            std::env::temp_dir(),
        );

        let first = process
            .events
            .recv_timeout(Duration::from_secs(5))
            .expect("primeiro evento não chegou");
        assert!(
            matches!(first, ProcessEvent::Output(_, ref text) if text.contains("inicio")),
            "esperava saída inicial, veio {first:?}"
        );

        let (rest, exit) = collect_until_finished(process.events, Duration::from_secs(10));
        assert!(rest.contains("fim"));
        assert_eq!(exit.code, Some(0));
        assert!(!exit.stopped);
    }

    #[test]
    fn stop_terminates_process_group() {
        let process = RunningProcess::spawn("sleep 30".to_string(), std::env::temp_dir());

        let deadline = Instant::now() + Duration::from_secs(5);
        while process.pid.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_ne!(
            process.pid.load(Ordering::SeqCst),
            0,
            "PID não foi registrado"
        );

        process.stop();
        let (_, exit) = collect_until_finished(process.events, Duration::from_secs(10));

        assert!(exit.stopped);
        assert!(exit.code.is_none());
    }

    #[test]
    fn marks_stderr_separately() {
        let process = RunningProcess::spawn(
            "printf 'saida\\n'; printf 'erro\\n' >&2".to_string(),
            std::env::temp_dir(),
        );

        let mut stdout = String::new();
        let mut stderr = String::new();
        let deadline = Instant::now() + Duration::from_secs(10);

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match process.events.recv_timeout(remaining) {
                Ok(ProcessEvent::Output(OutputKind::Stdout, text)) => stdout.push_str(&text),
                Ok(ProcessEvent::Output(OutputKind::Stderr, text)) => stderr.push_str(&text),
                Ok(ProcessEvent::Output(_, _)) => unreachable!(),
                Ok(ProcessEvent::Finished(_)) => break,
                Ok(ProcessEvent::Failed(message)) => panic!("falha inesperada: {message}"),
                Err(RecvTimeoutError::Timeout) => panic!("tempo esgotado"),
                Err(RecvTimeoutError::Disconnected) => panic!("canal desconectado"),
            }
        }

        assert_eq!(stdout, "saida\n");
        assert_eq!(stderr, "erro\n");
    }

    #[test]
    fn limits_output_growth() {
        let mut app = RustIdeApp::default();

        for _ in 0..(MAX_OUTPUT_BYTES / 1024 + 10) {
            app.push_output(OutputKind::Stdout, &"x".repeat(1024));
        }

        assert!(app.output_bytes <= MAX_OUTPUT_BYTES);
        assert!(app.output.len() <= MAX_OUTPUT_CHUNKS);
    }
}
