use eframe::egui;
use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use crate::editor::EditorState;
use crate::fs::{FileNode, read_dir_nodes};
use crate::process::{OutputKind, ProcessEvent, RunningProcess};

const MAX_OUTPUT_BYTES: usize = 512 * 1024;
const MAX_OUTPUT_CHUNKS: usize = 4096;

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

#[derive(Default)]
pub struct RustIdeApp {
    workspace_dir: Option<PathBuf>,
    file_tree: Vec<FileNode>,
    editor: EditorState,
    output: VecDeque<OutputChunk>,
    output_bytes: usize,
    command: String,
    process: Option<RunningProcess>,
    pending_action: Option<PendingAction>,
    close_confirmed: bool,
}

impl RustIdeApp {
    fn request_action(&mut self, action: PendingAction) {
        if self.editor.dirty {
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
                self.editor.dirty = false;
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
        self.editor.clear();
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
        if self.editor.selected_file.as_ref() == Some(&path) {
            return;
        }
        self.request_action(PendingAction::OpenFile(path));
    }

    fn open_file_now(&mut self, path: PathBuf) {
        match fs::read_to_string(&path) {
            Ok(content) => {
                self.editor.text = content;
                self.editor.selected_file = Some(path);
                self.editor.dirty = false;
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
        let Some(path) = self.editor.selected_file.clone() else {
            self.push_output(
                OutputKind::Info,
                "Nenhum arquivo selecionado para salvar.\n",
            );
            return false;
        };

        match fs::write(&path, &self.editor.text) {
            Ok(()) => {
                self.editor.dirty = false;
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
                match process.try_recv() {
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
                self.editor.dirty = false;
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

        if ctx.input(|i| i.viewport().close_requested()) && self.editor.dirty {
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
                    let selected = self.editor.selected_file.clone();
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
            ui.heading(self.editor.title());
            ui.separator();

            egui::ScrollArea::both().show(ui, |ui| {
                let response = ui.add(
                    egui::TextEdit::multiline(&mut self.editor.text)
                        .font(egui::TextStyle::Monospace)
                        .code_editor()
                        .desired_width(f32::INFINITY)
                        .desired_rows(30),
                );
                if response.changed() && self.editor.selected_file.is_some() {
                    self.editor.dirty = true;
                }
            });
        });

        self.show_pending_action_modal(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
