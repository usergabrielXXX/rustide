use eframe::egui;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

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
        let command = self.command.trim().to_string();
        if command.is_empty() {
            return;
        }

        let cwd = self
            .workspace_dir
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        let result = Command::new("bash")
            .arg("-lc")
            .arg(&command)
            .current_dir(&cwd)
            .output();

        match result {
            Ok(out) => {
                self.output.push_str(&format!("$ {command}\n"));
                if !out.stdout.is_empty() {
                    self.output.push_str(&String::from_utf8_lossy(&out.stdout));
                }
                if !out.stderr.is_empty() {
                    self.output.push_str(&String::from_utf8_lossy(&out.stderr));
                }
                if !self.output.ends_with('\n') {
                    self.output.push('\n');
                }
            }
            Err(err) => {
                self.output
                    .push_str(&format!("Falha ao executar comando: {err}\n"));
            }
        }
    }
}

impl eframe::App for RustIdeApp {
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

                    if ui.button("Executar").clicked() || run {
                        self.run_command();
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
