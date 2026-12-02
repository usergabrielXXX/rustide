use eframe::egui;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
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

#[derive(Default)]
struct RustIdeApp {
    workspace_dir: Option<PathBuf>,
    files: Vec<PathBuf>,
    selected_file: Option<PathBuf>,
    editor_text: String,
    output: String,
    command: String,
    process: Option<RunningProcess>,
}

#[derive(Debug)]
enum ProcessEvent {
    Output(String),
    Finished(Option<i32>),
    Failed(String),
}

struct RunningProcess {
    events: Receiver<ProcessEvent>,
}

impl RunningProcess {
    fn spawn(command: String, cwd: PathBuf) -> Self {
        let (sender, events) = mpsc::channel();

        thread::spawn(move || {
            let mut child = match Command::new("bash")
                .arg("-lc")
                .arg(&command)
                .current_dir(&cwd)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
            {
                Ok(child) => child,
                Err(err) => {
                    let _ = sender.send(ProcessEvent::Failed(err.to_string()));
                    let _ = sender.send(ProcessEvent::Finished(None));
                    return;
                }
            };

            let readers: Vec<_> = [
                child
                    .stdout
                    .take()
                    .map(|stdout| Box::new(stdout) as Box<dyn Read + Send>),
                child
                    .stderr
                    .take()
                    .map(|stderr| Box::new(stderr) as Box<dyn Read + Send>),
            ]
            .into_iter()
            .flatten()
            .map(|reader| spawn_reader(reader, sender.clone()))
            .collect();

            let status = child.wait();
            for reader in readers {
                let _ = reader.join();
            }

            match status {
                Ok(status) => {
                    let _ = sender.send(ProcessEvent::Finished(status.code()));
                }
                Err(err) => {
                    let _ = sender.send(ProcessEvent::Failed(err.to_string()));
                    let _ = sender.send(ProcessEvent::Finished(None));
                }
            }
        });

        Self { events }
    }
}

fn spawn_reader(
    mut reader: Box<dyn Read + Send>,
    sender: mpsc::Sender<ProcessEvent>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut buffer = [0_u8; 4096];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let text = String::from_utf8_lossy(&buffer[..read]).into_owned();
                    if sender.send(ProcessEvent::Output(text)).is_err() {
                        break;
                    }
                }
            }
        }
    })
}

impl RustIdeApp {
    fn open_folder(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.load_folder(path);
        }
    }

    fn load_folder(&mut self, path: PathBuf) {
        self.files.clear();
        if let Ok(entries) = fs::read_dir(&path) {
            let mut files = Vec::new();
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() {
                    files.push(p);
                }
            }
            files.sort();
            self.files = files;
        }
        self.workspace_dir = Some(path);
        self.output.push_str("Pasta aberta.\n");
    }

    fn open_file(&mut self, path: PathBuf) {
        match fs::read_to_string(&path) {
            Ok(content) => {
                self.editor_text = content;
                self.selected_file = Some(path);
            }
            Err(err) => {
                self.output
                    .push_str(&format!("Erro ao abrir arquivo: {err}\n"));
            }
        }
    }

    fn save_file(&mut self) {
        let Some(path) = self.selected_file.clone() else {
            self.output
                .push_str("Nenhum arquivo selecionado para salvar.\n");
            return;
        };

        match fs::write(&path, &self.editor_text) {
            Ok(()) => self
                .output
                .push_str(&format!("Salvo: {}\n", path.display())),
            Err(err) => self.output.push_str(&format!("Erro ao salvar: {err}\n")),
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

        self.output.push_str(&format!("$ {command}\n"));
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
                ProcessEvent::Output(text) => self.output.push_str(&text),
                ProcessEvent::Finished(_code) => finished = true,
                ProcessEvent::Failed(message) => {
                    self.output
                        .push_str(&format!("Falha ao executar comando: {message}\n"));
                }
            }
        }

        if finished || disconnected {
            if !self.output.ends_with('\n') {
                self.output.push('\n');
            }
            self.process = None;
        }
    }
}

impl eframe::App for RustIdeApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_process();
        if self.process.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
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
                ui.heading("Saída");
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
                    if running {
                        ui.spinner();
                        ui.label("Executando...");
                    }
                });

                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.output)
                                .font(egui::TextStyle::Monospace)
                                .desired_rows(8)
                                .lock_focus(true)
                                .desired_width(f32::INFINITY),
                        );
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
                    let files = self.files.clone();
                    for path in files {
                        let name = path
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.display().to_string());
                        let selected = self.selected_file.as_ref() == Some(&path);
                        if ui.selectable_label(selected, name).clicked() {
                            self.open_file(path);
                        }
                    }
                });
            });

        egui::CentralPanel::default().show(ui, |ui| {
            let title = self
                .selected_file
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "Sem arquivo aberto".to_string());
            ui.heading(title);
            ui.separator();

            egui::ScrollArea::both().show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.editor_text)
                        .font(egui::TextStyle::Monospace)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(30),
                );
            });
        });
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
    ) -> (String, Option<i32>) {
        let deadline = Instant::now() + timeout;
        let mut output = String::new();

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(remaining) {
                Ok(ProcessEvent::Output(text)) => output.push_str(&text),
                Ok(ProcessEvent::Finished(code)) => return (output, code),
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

        let (output, code) = collect_until_finished(process.events, Duration::from_secs(10));

        assert_eq!(output, "primeira\nsegunda\n");
        assert_eq!(code, Some(7));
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
            matches!(first, ProcessEvent::Output(ref text) if text.contains("inicio")),
            "esperava saída inicial, veio {first:?}"
        );

        let (rest, code) = collect_until_finished(process.events, Duration::from_secs(10));
        assert!(rest.contains("fim"));
        assert_eq!(code, Some(0));
    }
}
