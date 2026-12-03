use eframe::egui;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::TryRecvError;
use std::time::Duration;

use crate::dap::{self, DapClient, DapUpdate, LaunchConfig, ScopeVariables, StackFrame, Variable};
use crate::editor::EditorState;
use crate::fs::{FileNode, read_dir_nodes};
use crate::lsp::{self, CompletionItem, LspClient, LspUpdate};
use crate::persist::{
    self, BuildConfig, MAX_BUILD_CONFIGS, MAX_FONT_SIZE, MAX_HISTORY, MIN_FONT_SIZE,
    PersistedState, Preferences, ThemeChoice,
};
use crate::plugin::{self, Plugin};
use crate::process::{OutputKind, ProcessEvent, RunningProcess};
use crate::terminal::Terminal;

const MAX_OUTPUT_BYTES: usize = 512 * 1024;
const MAX_OUTPUT_CHUNKS: usize = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BottomTab {
    #[default]
    Output,
    Terminal,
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
    CloseTab(usize),
}

#[derive(Clone)]
enum FileDialogState {
    NewFile { name: String },
    Rename { idx: usize, name: String },
    DeleteConfirm { idx: usize },
    ExternalChange { idx: usize },
}

#[derive(Default)]
struct FindBarState {
    open: bool,
    query: String,
    replace: String,
    case_sensitive: bool,
    status: String,
}

#[derive(Default)]
struct CompletionState {
    open: bool,
    items: Vec<CompletionItem>,
}

#[derive(Clone)]
struct BuildConfigDialog {
    name: String,
    command: String,
    folder: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProgramAction {
    Debug,
    Run,
}

#[derive(Clone)]
struct ProgramDialog {
    action: ProgramAction,
    program: String,
    args: String,
}

#[derive(Default)]
struct DebugState {
    open: bool,
    paused: bool,
    frames: Vec<StackFrame>,
    selected_frame: usize,
    scopes: Vec<ScopeVariables>,
    children: BTreeMap<i64, Vec<Variable>>,
    pending_children: BTreeSet<i64>,
    status: String,
}

#[derive(Clone, Debug)]
struct ProjectSearchResult {
    path: PathBuf,
    line: usize,
    column: usize,
    text: String,
}

#[derive(Default)]
struct ProjectSearchState {
    open: bool,
    query: String,
    results: Vec<ProjectSearchResult>,
    status: String,
}

pub struct RustIdeApp {
    workspace_dir: Option<PathBuf>,
    file_tree: Vec<FileNode>,
    editor: EditorState,
    output: VecDeque<OutputChunk>,
    output_bytes: usize,
    command: String,
    command_history: Vec<String>,
    process: Option<RunningProcess>,
    pending_action: Option<PendingAction>,
    close_confirmed: bool,
    file_dialog: Option<FileDialogState>,
    find: FindBarState,
    project_search: ProjectSearchState,
    pending_jump: Option<(PathBuf, usize, usize)>,
    preferences: Preferences,
    apply_prefs: bool,
    lsp: LspClient,
    completion: CompletionState,
    show_diagnostics: bool,
    build_configs: Vec<BuildConfig>,
    build_config_dialog: Option<BuildConfigDialog>,
    plugins: Vec<Plugin>,
    dap: DapClient,
    debug: DebugState,
    debug_breakpoints: BTreeMap<PathBuf, Vec<u32>>,
    program_dialog: Option<ProgramDialog>,
    last_debug: Option<LaunchConfig>,
    last_run: Option<LaunchConfig>,
    bottom_tab: BottomTab,
    terminal: Option<Terminal>,
    terminal_focused: bool,
    terminal_focus_requested: bool,
}

impl Default for RustIdeApp {
    fn default() -> Self {
        let mut app = Self::new_empty();
        let persisted = persist::load();
        app.command_history = persisted.history;
        app.preferences = persisted.preferences;
        app.build_configs = persisted.build_configs;

        if let Some(folder) = persisted.last_folder {
            if folder.is_dir() {
                app.load_folder(folder);
                app.push_output(OutputKind::Info, "Última pasta restaurada.\n");
            } else {
                app.push_output(
                    OutputKind::Error,
                    &format!("Última pasta não encontrada: {}\n", folder.display()),
                );
            }
        } else {
            app.reload_plugins(false);
        }

        app.command = persisted.last_command;
        app
    }
}

impl RustIdeApp {
    fn new_empty() -> Self {
        Self {
            workspace_dir: None,
            file_tree: Vec::new(),
            editor: EditorState::default(),
            output: VecDeque::new(),
            output_bytes: 0,
            command: String::new(),
            command_history: Vec::new(),
            process: None,
            pending_action: None,
            close_confirmed: false,
            file_dialog: None,
            find: FindBarState::default(),
            project_search: ProjectSearchState::default(),
            pending_jump: None,
            preferences: Preferences::default(),
            apply_prefs: true,
            lsp: LspClient::default(),
            completion: CompletionState::default(),
            show_diagnostics: false,
            build_configs: Vec::new(),
            build_config_dialog: None,
            plugins: Vec::new(),
            dap: DapClient::default(),
            debug: DebugState::default(),
            debug_breakpoints: BTreeMap::new(),
            program_dialog: None,
            last_debug: None,
            last_run: None,
            bottom_tab: BottomTab::Output,
            terminal: None,
            terminal_focused: false,
            terminal_focus_requested: false,
        }
    }

    fn persist_state(&self) {
        let state = PersistedState {
            last_folder: self.workspace_dir.clone(),
            last_command: self.command.trim().to_string(),
            history: self.command_history.clone(),
            build_configs: self.build_configs.clone(),
            preferences: self.preferences,
        };
        if let Err(err) = persist::save(&state) {
            eprintln!("RustIDE: não foi possível salvar o estado: {err}");
        }
    }

    fn record_command(&mut self, command: &str) {
        self.command_history.retain(|item| item != command);
        self.command_history.insert(0, command.to_string());
        self.command_history.truncate(MAX_HISTORY);
    }

    fn apply_preferences(&mut self, ctx: &egui::Context) {
        ctx.set_theme(match self.preferences.theme {
            ThemeChoice::System => egui::ThemePreference::System,
            ThemeChoice::Dark => egui::ThemePreference::Dark,
            ThemeChoice::Light => egui::ThemePreference::Light,
        });

        let size = f32::from(self.preferences.font_size);
        ctx.all_styles_mut(|style| {
            if let Some(font) = style.text_styles.get_mut(&egui::TextStyle::Small) {
                *font = egui::FontId::proportional((size - 3.0).max(8.0));
            }
            if let Some(font) = style.text_styles.get_mut(&egui::TextStyle::Body) {
                *font = egui::FontId::proportional(size);
            }
            if let Some(font) = style.text_styles.get_mut(&egui::TextStyle::Monospace) {
                *font = egui::FontId::monospace(size);
            }
            if let Some(font) = style.text_styles.get_mut(&egui::TextStyle::Button) {
                *font = egui::FontId::proportional(size);
            }
            if let Some(font) = style.text_styles.get_mut(&egui::TextStyle::Heading) {
                *font = egui::FontId::proportional(size + 8.0);
            }
        });

        self.apply_prefs = false;
    }

    fn request_action(&mut self, action: PendingAction) {
        if self.editor.any_dirty() {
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
                for doc in &mut self.editor.documents {
                    doc.dirty = false;
                }
                self.close_confirmed = true;
            }
            PendingAction::CloseTab(idx) => {
                if let Some(path) = self.editor.documents.get(idx).map(|doc| doc.path.clone()) {
                    self.lsp.did_close(&path);
                }
                self.editor.close(idx);
            }
        }
    }

    fn pick_and_load_folder(&mut self) {
        if let Some(path) = rfd::FileDialog::new().pick_folder() {
            self.load_folder(path);
            self.persist_state();
        }
    }

    fn open_folder(&mut self) {
        self.request_action(PendingAction::PickFolder);
    }

    fn load_folder(&mut self, path: PathBuf) {
        if let Some(process) = self.process.take() {
            process.stop();
        }
        self.lsp.stop();
        self.dap.stop();
        self.debug = DebugState::default();
        self.debug_breakpoints.clear();
        self.last_debug = None;
        self.terminal = None;
        self.terminal_focused = false;
        self.terminal_focus_requested = false;
        self.bottom_tab = BottomTab::Output;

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
        self.reload_plugins(false);
    }

    fn refresh_file_tree(&mut self) {
        let Some(dir) = self.workspace_dir.clone() else {
            return;
        };
        let (nodes, errors) = read_dir_nodes(&dir);
        self.file_tree = nodes;
        for err in errors {
            self.push_output(OutputKind::Error, &format!("{err}\n"));
        }
    }

    fn request_open_file(&mut self, path: PathBuf) {
        if self.editor.active_path() == Some(path.as_path()) {
            return;
        }
        if let Some(idx) = self.editor.documents.iter().position(|d| d.path == path) {
            self.editor.active = Some(idx);
            return;
        }
        self.request_action(PendingAction::OpenFile(path));
    }

    fn request_close_tab(&mut self, idx: usize) {
        let Some(doc) = self.editor.documents.get(idx) else {
            return;
        };
        if doc.dirty {
            self.pending_action = Some(PendingAction::CloseTab(idx));
        } else {
            let path = doc.path.clone();
            self.lsp.did_close(&path);
            self.editor.close(idx);
        }
    }

    fn decode_text(bytes: Vec<u8>) -> Result<String, &'static str> {
        if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
            return Err("codificação UTF-16 não suportada");
        }
        if bytes.iter().take(8192).any(|byte| *byte == 0) {
            return Err("o arquivo parece ser binário");
        }
        match String::from_utf8(bytes) {
            Ok(text) => Ok(text),
            Err(_) => Err("o conteúdo não está em UTF-8"),
        }
    }

    fn open_file_now(&mut self, path: PathBuf) {
        if let Some(idx) = self.editor.documents.iter().position(|d| d.path == path) {
            self.editor.active = Some(idx);
            return;
        }

        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) => {
                self.push_output(
                    OutputKind::Error,
                    &format!("Erro ao abrir arquivo: {err}\n"),
                );
                return;
            }
        };

        match Self::decode_text(bytes) {
            Ok(content) => {
                let disk_modified = fs::metadata(&path).and_then(|m| m.modified()).ok();
                let root = self.lsp_root(&path);
                if let Some(err) = self.lsp.did_open(&root, &path, &content) {
                    self.push_output(OutputKind::Error, &format!("LSP: {err}\n"));
                }
                self.editor.open_or_activate(path, content, disk_modified);
            }
            Err(reason) => {
                self.push_output(
                    OutputKind::Error,
                    &format!(
                        "Não foi possível abrir \"{}\" como texto: {reason}. \
                         A IDE edita apenas arquivos UTF-8; converta o arquivo ou use outro editor.\n",
                        path.display()
                    ),
                );
            }
        }
    }

    fn save_file(&mut self) -> bool {
        let Some(idx) = self.editor.active else {
            self.push_output(
                OutputKind::Info,
                "Nenhum arquivo selecionado para salvar.\n",
            );
            return false;
        };
        self.save_document(idx)
    }

    fn save_document(&mut self, idx: usize) -> bool {
        self.save_document_inner(idx, false)
    }

    fn save_document_force(&mut self, idx: usize) -> bool {
        self.save_document_inner(idx, true)
    }

    fn save_document_inner(&mut self, idx: usize, force: bool) -> bool {
        let Some(doc) = self.editor.documents.get(idx) else {
            return false;
        };
        let path = doc.path.clone();
        let text = doc.text.clone();
        let known_modified = doc.disk_modified;

        if !force
            && let Some(known) = known_modified
            && let Ok(current) = fs::metadata(&path).and_then(|m| m.modified())
            && current != known
        {
            self.file_dialog = Some(FileDialogState::ExternalChange { idx });
            self.push_output(
                OutputKind::Error,
                &format!(
                    "Arquivo alterado no disco: {}. Salve novamente para sobrescrever ou recarregue.\n",
                    path.display()
                ),
            );
            return false;
        }

        match fs::write(&path, &text) {
            Ok(()) => {
                let disk_modified = fs::metadata(&path).and_then(|m| m.modified()).ok();
                if let Some(doc) = self.editor.documents.get_mut(idx) {
                    doc.dirty = false;
                    doc.disk_modified = disk_modified;
                }
                self.push_output(OutputKind::Info, &format!("Salvo: {}\n", path.display()));
                true
            }
            Err(err) => {
                self.push_output(OutputKind::Error, &format!("Erro ao salvar: {err}\n"));
                false
            }
        }
    }

    fn save_all_dirty(&mut self) -> bool {
        let dirty_indices: Vec<usize> = self
            .editor
            .documents
            .iter()
            .enumerate()
            .filter_map(|(i, d)| if d.dirty { Some(i) } else { None })
            .collect();
        let mut ok = true;
        for idx in dirty_indices {
            if !self.save_document(idx) {
                ok = false;
            }
        }
        ok
    }

    fn save_file_as(&mut self) {
        let Some(idx) = self.editor.active else {
            self.push_output(
                OutputKind::Info,
                "Nenhum arquivo selecionado para salvar.\n",
            );
            return;
        };
        let Some(doc) = self.editor.documents.get(idx) else {
            return;
        };

        let mut dialog = rfd::FileDialog::new();
        if let Some(dir) = &self.workspace_dir {
            dialog = dialog.set_directory(dir);
        }
        if let Some(name) = doc.path.file_name().and_then(|n| n.to_str()) {
            dialog = dialog.set_file_name(name);
        }

        let Some(path) = dialog.save_file() else {
            return;
        };

        match fs::write(&path, &doc.text) {
            Ok(()) => {
                if let Some(doc) = self.editor.documents.get_mut(idx) {
                    doc.path = path.clone();
                    doc.dirty = false;
                }
                self.push_output(
                    OutputKind::Info,
                    &format!("Salvo como: {}\n", path.display()),
                );
                self.refresh_file_tree();
            }
            Err(err) => {
                self.push_output(OutputKind::Error, &format!("Erro ao salvar como: {err}\n"))
            }
        }
    }

    fn new_file_dialog(&mut self) {
        self.file_dialog = Some(FileDialogState::NewFile {
            name: String::new(),
        });
    }

    fn rename_active_dialog(&mut self) {
        let Some(idx) = self.editor.active else {
            return;
        };
        let Some(doc) = self.editor.documents.get(idx) else {
            return;
        };
        let name = doc
            .path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        self.file_dialog = Some(FileDialogState::Rename { idx, name });
    }

    fn delete_active_dialog(&mut self) {
        let Some(idx) = self.editor.active else {
            return;
        };
        self.file_dialog = Some(FileDialogState::DeleteConfirm { idx });
    }

    fn shell_quote(value: &str) -> String {
        if !value.is_empty()
            && value
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || "-_./:@%+,=".contains(ch))
        {
            value.to_string()
        } else {
            format!("'{}'", value.replace('\'', "'\\''"))
        }
    }

    /// Detects the build system used in `dir` and returns the command to run.
    fn project_build_command(dir: &Path) -> Option<String> {
        let has = |name: &str| dir.join(name).is_file();

        if has("CMakeLists.txt") {
            if dir.join("build").join("CMakeCache.txt").is_file() {
                return Some("cmake --build build".to_string());
            }
            return Some(
                "cmake -S . -B build -DCMAKE_EXPORT_COMPILE_COMMANDS=ON && cmake --build build"
                    .to_string(),
            );
        }
        if has("Cargo.toml") {
            return Some("cargo build".to_string());
        }
        if has("meson.build") {
            if dir.join("build").join("build.ninja").is_file()
                || dir.join("build").join("meson-private").is_dir()
            {
                return Some("meson compile -C build".to_string());
            }
            return Some("meson setup build && meson compile -C build".to_string());
        }
        if has("Makefile") || has("makefile") || has("GNUmakefile") {
            return Some("make".to_string());
        }
        if has("build.ninja") {
            return Some("ninja".to_string());
        }
        None
    }

    /// Builds a command to compile a single C, C++ or Rust source file.
    fn single_file_build_command(
        path: &Path,
        workspace: Option<&Path>,
    ) -> Option<(String, PathBuf)> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        let (compiler, flags) = match extension.as_str() {
            "c" => ("cc", "-std=c17"),
            "cpp" | "cc" | "cxx" | "c++" => ("c++", "-std=c++17"),
            "rs" => ("rustc", ""),
            _ => return None,
        };

        let base = workspace
            .map(Path::to_path_buf)
            .or_else(|| path.parent().map(Path::to_path_buf))?;
        let stem = path.file_stem()?.to_string_lossy().to_string();
        let output = base.join("build").join(&stem);
        let source = Self::shell_quote(&path.to_string_lossy());
        let out = Self::shell_quote(&output.to_string_lossy());

        let compile = if compiler == "rustc" {
            format!("rustc {source} -o {out}")
        } else {
            format!("{compiler} {flags} -g -O0 -Wall -Wextra {source} -o {out}")
        };
        Some((format!("mkdir -p build && {compile}"), output))
    }

    fn current_build_folder(&self) -> Option<PathBuf> {
        self.workspace_dir.clone().or_else(|| {
            self.editor
                .active_doc()
                .and_then(|doc| doc.path.parent().map(Path::to_path_buf))
        })
    }

    /// Configurações globais e as salvas para a pasta atual.
    fn visible_build_configs(&self) -> Vec<BuildConfig> {
        let folder = self.current_build_folder();
        self.build_configs
            .iter()
            .filter(|config| match (&config.folder, &folder) {
                (None, _) => true,
                (Some(config_folder), Some(folder)) => config_folder == folder,
                (Some(_), None) => false,
            })
            .cloned()
            .collect()
    }

    fn spawn_command_in(&mut self, command: String, cwd: PathBuf) {
        if command.trim().is_empty() {
            return;
        }
        self.record_command(&command);
        self.persist_state();
        self.push_output(OutputKind::Command, &format!("$ {command}\n"));
        self.process = Some(RunningProcess::spawn(command, cwd));
    }

    fn reload_plugins(&mut self, report: bool) {
        let load = plugin::load_plugins(self.workspace_dir.as_deref());
        self.plugins = load.plugins;
        if report {
            self.push_output(
                OutputKind::Info,
                &format!("{} plugin(s) carregado(s).\n", self.plugins.len()),
            );
        }
        for warning in load.warnings {
            self.push_output(OutputKind::Error, &format!("Plugin: {warning}\n"));
        }
    }

    fn run_plugin(&mut self, index: usize) {
        if self.process.is_some() {
            self.push_output(
                OutputKind::Info,
                "Já existe um comando em execução. Aguarde ou clique em Parar.\n",
            );
            return;
        }
        let Some(plugin) = self.plugins.get(index).cloned() else {
            return;
        };

        let cwd = self
            .workspace_dir
            .clone()
            .or_else(|| {
                self.editor
                    .active_path()
                    .and_then(|path| path.parent().map(Path::to_path_buf))
            })
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));

        let mut envs = Vec::new();
        if let Some(workspace) = &self.workspace_dir {
            envs.push((
                "RUSTIDE_WORKSPACE".to_string(),
                workspace.display().to_string(),
            ));
        }
        if let Some(path) = self.editor.active_path() {
            envs.push(("RUSTIDE_FILE".to_string(), path.display().to_string()));
            if let Some(parent) = path.parent() {
                envs.push(("RUSTIDE_FILE_DIR".to_string(), parent.display().to_string()));
            }
        }

        self.push_output(
            OutputKind::Command,
            &format!("$ [plugin:{}] {}\n", plugin.name, plugin.command),
        );
        self.process = Some(RunningProcess::spawn_with_env(plugin.command, cwd, envs));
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
        self.spawn_command_in(command, cwd);
    }

    fn compile_project(&mut self) {
        if self.process.is_some() {
            self.push_output(
                OutputKind::Info,
                "Já existe um comando em execução. Aguarde ou clique em Parar.\n",
            );
            return;
        }

        let Some(dir) = self.current_build_folder() else {
            self.push_output(
                OutputKind::Info,
                "Abra uma pasta (ou um arquivo) para compilar o projeto.\n",
            );
            return;
        };

        let Some(command) = Self::project_build_command(&dir) else {
            self.push_output(
                OutputKind::Info,
                "Nenhum sistema de build detectado (CMake, Cargo, Meson, Make ou Ninja). \
                 Compilando o arquivo atual.\n",
            );
            self.compile_active_file();
            return;
        };

        if !self.save_all_dirty() {
            self.push_output(
                OutputKind::Info,
                "Compilação cancelada: não foi possível salvar todos os arquivos.\n",
            );
            return;
        }

        self.push_output(
            OutputKind::Info,
            &format!("Compilando projeto em {}...\n", dir.display()),
        );
        self.spawn_command_in(command, dir);
    }

    fn compile_active_file(&mut self) {
        if self.process.is_some() {
            self.push_output(
                OutputKind::Info,
                "Já existe um comando em execução. Aguarde ou clique em Parar.\n",
            );
            return;
        }

        let Some(idx) = self.editor.active else {
            self.push_output(OutputKind::Info, "Nenhum arquivo aberto para compilar.\n");
            return;
        };
        let Some(path) = self.editor.documents.get(idx).map(|doc| doc.path.clone()) else {
            return;
        };

        let workspace = self.workspace_dir.clone();
        let Some((command, output)) = Self::single_file_build_command(&path, workspace.as_deref())
        else {
            self.push_output(
                OutputKind::Info,
                "Compilação de arquivo único suportada para C, C++ e Rust.\n\
                 Para cabeçalhos, compile o projeto.\n",
            );
            return;
        };

        if !self.save_all_dirty() {
            self.push_output(
                OutputKind::Info,
                "Compilação cancelada: não foi possível salvar os arquivos.\n",
            );
            return;
        }

        let cwd = workspace
            .or_else(|| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        self.push_output(
            OutputKind::Info,
            &format!(
                "Compilando {}...\nBinário: {}\n",
                path.display(),
                output.display()
            ),
        );
        self.spawn_command_in(command, cwd);
    }

    fn open_build_config_dialog(&mut self) {
        let folder = self.current_build_folder();
        let default_command = if !self.command.trim().is_empty() {
            self.command.trim().to_string()
        } else {
            folder
                .as_deref()
                .and_then(Self::project_build_command)
                .unwrap_or_default()
        };
        self.build_config_dialog = Some(BuildConfigDialog {
            name: "Build".to_string(),
            command: default_command,
            folder,
        });
    }

    fn save_build_config(&mut self, dialog: &BuildConfigDialog) {
        let name = dialog.name.trim();
        let command = dialog.command.trim();
        if name.is_empty() || command.is_empty() {
            self.push_output(
                OutputKind::Error,
                "Informe nome e comando da configuração de build.\n",
            );
            return;
        }

        let config = BuildConfig {
            name: name.to_string(),
            command: command.to_string(),
            folder: dialog.folder.clone(),
        };
        if let Some(existing) = self
            .build_configs
            .iter_mut()
            .find(|item| item.name == config.name && item.folder == config.folder)
        {
            *existing = config;
        } else {
            self.build_configs.push(config);
            if self.build_configs.len() > MAX_BUILD_CONFIGS {
                let excess = self.build_configs.len() - MAX_BUILD_CONFIGS;
                self.build_configs.drain(0..excess);
            }
        }
        self.build_config_dialog = None;
        self.persist_state();
        self.push_output(
            OutputKind::Info,
            &format!("Configuração de build \"{name}\" salva.\n"),
        );
    }

    fn remove_build_config(&mut self, name: &str, folder: &Option<PathBuf>) {
        self.build_configs
            .retain(|config| !(config.name == name && &config.folder == folder));
        self.persist_state();
        self.push_output(
            OutputKind::Info,
            &format!("Configuração de build \"{name}\" removida.\n"),
        );
    }

    fn run_build_config(&mut self, config: BuildConfig) {
        if self.process.is_some() {
            self.push_output(
                OutputKind::Info,
                "Já existe um comando em execução. Aguarde ou clique em Parar.\n",
            );
            return;
        }
        if !self.save_all_dirty() {
            self.push_output(
                OutputKind::Info,
                "Build cancelado: não foi possível salvar os arquivos.\n",
            );
            return;
        }

        let cwd = config
            .folder
            .clone()
            .or_else(|| self.current_build_folder())
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        self.push_output(
            OutputKind::Info,
            &format!("Executando build \"{}\"...\n", config.name),
        );
        self.spawn_command_in(config.command, cwd);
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

    fn editor_id(path: &std::path::Path) -> egui::Id {
        egui::Id::unique(("editor_text", path))
    }

    fn cursor_line_col(text: &str, char_index: usize) -> (usize, usize) {
        let mut line = 1usize;
        let mut column = 1usize;
        for (i, ch) in text.chars().enumerate() {
            if i >= char_index {
                break;
            }
            if ch == '\n' {
                line += 1;
                column = 1;
            } else {
                column += 1;
            }
        }
        (line, column)
    }

    fn detect_line_ending(text: &str) -> &'static str {
        let crlf = text.matches("\r\n").count();
        let lf = text.matches('\n').count() - crlf;
        let cr = text.matches('\r').count() - crlf;
        match (crlf > 0, lf > 0 || cr > 0) {
            (true, true) => "Misto",
            (true, false) => "CRLF",
            (false, _) if cr > 0 => "CR",
            _ => "LF",
        }
    }

    fn status_bar_ui(&mut self, ui: &mut egui::Ui) {
        let active = self.editor.active_doc().map(|doc| {
            let editor_id = Self::editor_id(&doc.path);
            let (line, column, selected) = egui::TextEdit::load_state(ui.ctx(), editor_id)
                .and_then(|state| state.cursor.char_range())
                .map(|range| {
                    let range = range.as_sorted_char_range();
                    let start = range.start.0;
                    let end = range.end.0;
                    let (line, column) = Self::cursor_line_col(&doc.text, start);
                    (line, column, end.saturating_sub(start))
                })
                .unwrap_or((1, 1, 0));
            (
                doc.path.clone(),
                doc.text.starts_with('\u{feff}'),
                Self::detect_line_ending(&doc.text),
                doc.dirty,
                (line, column, selected),
            )
        });

        let Some((path, bom, line_ending, dirty, (line, column, selected))) = active else {
            ui.horizontal(|ui| {
                ui.label("Nenhum arquivo aberto");
                ui.separator();
                ui.label(format!("LSP: {}", self.lsp.status()));
            });
            return;
        };

        ui.horizontal(|ui| {
            ui.label(format!("Linha {line}, Coluna {column}"));
            if selected > 0 {
                ui.separator();
                ui.label(format!("{selected} selecionado(s)"));
            }
            ui.separator();
            ui.label(if bom { "UTF-8 (BOM)" } else { "UTF-8" });
            ui.separator();
            ui.label(line_ending);

            if dirty {
                ui.separator();
                ui.label("Modificado");
            }

            ui.separator();
            ui.label(format!("LSP: {}", self.lsp.status()));

            ui.separator();
            let debug_label = if self.dap.is_running() {
                format!("DAP: {}", self.dap.status())
            } else {
                "DAP: inativo".to_string()
            };
            if ui.selectable_label(false, debug_label).clicked() {
                self.debug.open = true;
            }
            let breakpoint_count: usize = self.debug_breakpoints.values().map(Vec::len).sum();
            if breakpoint_count > 0 {
                ui.separator();
                if ui
                    .selectable_label(false, format!("{breakpoint_count} breakpoint(s)"))
                    .clicked()
                {
                    self.debug.open = true;
                }
            }

            let (errors, warnings) = self
                .lsp
                .diagnostics()
                .get(&path)
                .map(|items| {
                    let mut errors = 0usize;
                    let mut warnings = 0usize;
                    for item in items {
                        match item.severity {
                            lsp::DiagnosticSeverity::Error => errors += 1,
                            lsp::DiagnosticSeverity::Warning => warnings += 1,
                            _ => {}
                        }
                    }
                    (errors, warnings)
                })
                .unwrap_or((0, 0));

            ui.separator();
            let label = format!("{errors} erro(s), {warnings} aviso(s)");
            if ui.selectable_label(false, label).clicked() {
                self.show_diagnostics = true;
            }
        });
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let (
            ctrl_o,
            ctrl_s,
            ctrl_w,
            ctrl_enter,
            ctrl_f,
            ctrl_shift_f,
            ctrl_b,
            ctrl_shift_b,
            ctrl_f5,
            zoom_in,
            zoom_out,
        ) = ctx.input(|i| {
            let ctrl = i.modifiers.ctrl || i.modifiers.command;
            (
                ctrl && i.key_pressed(egui::Key::O),
                ctrl && i.key_pressed(egui::Key::S),
                ctrl && i.key_pressed(egui::Key::W),
                ctrl && i.key_pressed(egui::Key::Enter),
                ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::F),
                ctrl && i.modifiers.shift && i.key_pressed(egui::Key::F),
                ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::B),
                ctrl && i.modifiers.shift && i.key_pressed(egui::Key::B),
                ctrl && i.key_pressed(egui::Key::F5),
                ctrl && (i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)),
                ctrl && i.key_pressed(egui::Key::Minus),
            )
        });
        if zoom_in {
            self.zoom_font(1);
        }
        if zoom_out {
            self.zoom_font(-1);
        }
        // Com o terminal focado, o teclado pertence ao shell. O zoom continua
        // funcionando acima; os demais atalhos globais são ignorados.
        if self.terminal_focused {
            return;
        }

        // Consome os atalhos do LSP para não inserir espaço no editor.
        let ctrl_space = ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::Space));
        let f12 = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F12));
        let f5 = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F5));
        let shift_f5 = ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F5));
        let f9 = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F9));
        let f10 = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F10));
        let f11 = ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F11));
        let shift_f11 = ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F11));

        if ctrl_o {
            self.open_folder();
        }
        if ctrl_s {
            self.save_file();
        }
        if ctrl_w && let Some(idx) = self.editor.active {
            self.request_close_tab(idx);
        }
        if ctrl_enter {
            self.run_command();
        }
        if ctrl_b {
            self.compile_project();
        }
        if ctrl_shift_b {
            self.compile_active_file();
        }
        if ctrl_f5 {
            self.run_last_or_dialog();
        }
        if ctrl_f {
            self.find.open = true;
        }
        if ctrl_shift_f {
            self.project_search.open = true;
        }
        if ctrl_space {
            self.request_completion(ctx);
        }
        if f12 {
            self.request_definition(ctx);
        }
        if f5 {
            self.debug_continue();
        }
        if shift_f5 {
            self.stop_debug();
        }
        if f9 {
            self.toggle_breakpoint(ctx);
        }
        if f10 {
            self.debug_next();
        }
        if f11 {
            self.debug_step_in();
        }
        if shift_f11 {
            self.debug_step_out();
        }
    }

    fn line_col_to_char_index(text: &str, line: usize, column: usize) -> usize {
        let mut current_line = 1usize;
        let mut current_col = 1usize;
        for (i, ch) in text.chars().enumerate() {
            if current_line == line && current_col == column {
                return i;
            }
            if ch == '\n' {
                current_line += 1;
                current_col = 1;
            } else {
                current_col += 1;
            }
        }
        text.chars().count()
    }

    fn compute_find_matches(text: &str, query: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
        if query.is_empty() {
            return Vec::new();
        }
        let text_chars: Vec<char> = text.chars().collect();
        let query_chars: Vec<char> = if case_sensitive {
            query.chars().collect()
        } else {
            query.chars().flat_map(|c| c.to_lowercase()).collect()
        };
        if query_chars.is_empty() || query_chars.len() > text_chars.len() {
            return Vec::new();
        }

        let mut matches = Vec::new();
        let mut i = 0;
        while i + query_chars.len() <= text_chars.len() {
            let window = &text_chars[i..i + query_chars.len()];
            let is_match = if case_sensitive {
                window == query_chars.as_slice()
            } else {
                window
                    .iter()
                    .flat_map(|c| c.to_lowercase())
                    .eq(query_chars.iter().copied())
            };
            if is_match {
                matches.push((i, i + query_chars.len()));
                i += query_chars.len().max(1);
            } else {
                i += 1;
            }
        }
        matches
    }

    fn collect_search_files(dir: &PathBuf, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if name == ".git" || name == "target" {
                continue;
            }
            if path.is_dir() {
                Self::collect_search_files(&path, out);
            } else if path.is_file() {
                out.push(path);
            }
        }
    }

    fn run_project_search(&mut self) {
        let query = self.project_search.query.trim().to_string();
        self.project_search.results.clear();
        if query.is_empty() {
            self.project_search.status = "Digite um termo para buscar.".to_string();
            return;
        }
        let Some(dir) = self.workspace_dir.clone() else {
            self.project_search.status = "Abra uma pasta primeiro.".to_string();
            return;
        };

        let mut files = Vec::new();
        Self::collect_search_files(&dir, &mut files);
        let query_lower = query.to_lowercase();
        let mut results = Vec::new();

        'outer: for path in files {
            let Ok(content) = fs::read_to_string(&path) else {
                continue;
            };
            for (line_idx, line) in content.lines().enumerate() {
                let line_lower = line.to_lowercase();
                if let Some(byte_col) = line_lower.find(&query_lower) {
                    let column = line[..byte_col].chars().count() + 1;
                    let text = line.trim();
                    let text = if text.len() > 160 {
                        let mut end = 160;
                        while end > 0 && !text.is_char_boundary(end) {
                            end -= 1;
                        }
                        format!("{}...", &text[..end])
                    } else {
                        text.to_string()
                    };
                    results.push(ProjectSearchResult {
                        path: path.clone(),
                        line: line_idx + 1,
                        column,
                        text,
                    });
                    if results.len() >= 500 {
                        break 'outer;
                    }
                }
            }
        }

        self.project_search.status = format!("{} resultado(s)", results.len());
        self.project_search.results = results;
    }

    fn show_project_search_window(&mut self, ctx: &egui::Context) {
        if !self.project_search.open {
            return;
        }
        let mut open = self.project_search.open;
        let mut run_search = false;
        let mut jump: Option<(PathBuf, usize, usize)> = None;

        egui::Window::new("Buscar no projeto")
            .open(&mut open)
            .default_size([700.0, 300.0])
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Buscar:");
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut self.project_search.query)
                            .desired_width(300.0),
                    );
                    if ui.button("Buscar").clicked()
                        || (response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    {
                        run_search = true;
                    }
                });
                ui.label(&self.project_search.status);
                ui.separator();
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for result in &self.project_search.results {
                        let label = format!(
                            "{}:{}:{}: {}",
                            result.path.display(),
                            result.line,
                            result.column,
                            result.text
                        );
                        if ui.selectable_label(false, label).clicked() {
                            jump = Some((result.path.clone(), result.line, result.column));
                        }
                    }
                });
            });

        self.project_search.open = open;
        if run_search {
            self.run_project_search();
        }
        if let Some((path, line, column)) = jump {
            self.pending_jump = Some((path.clone(), line, column));
            self.request_open_file(path);
        }
    }

    fn lsp_root(&self, path: &Path) -> PathBuf {
        self.workspace_dir
            .clone()
            .or_else(|| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// Lê o cursor do editor ativo como (caminho, texto, índice de caractere).
    fn active_cursor_info(&self, ctx: &egui::Context) -> Option<(PathBuf, String, usize)> {
        let doc = self.editor.active_doc()?;
        let editor_id = Self::editor_id(&doc.path);
        let char_index = egui::TextEdit::load_state(ctx, editor_id)
            .and_then(|state| state.cursor.char_range())
            .map(|range| range.as_sorted_char_range().start.0)
            .unwrap_or(0);
        Some((doc.path.clone(), doc.text.clone(), char_index))
    }

    fn request_completion(&mut self, ctx: &egui::Context) {
        let Some((path, text, cursor)) = self.active_cursor_info(ctx) else {
            self.push_output(
                OutputKind::Info,
                "Abra um arquivo C/C++ para usar completion.\n",
            );
            return;
        };
        if !lsp::is_c_family(&path) {
            self.push_output(
                OutputKind::Info,
                "Completion via clangd disponível apenas para arquivos C/C++.\n",
            );
            return;
        }

        let root = self.lsp_root(&path);
        if let Some(err) = self.lsp.did_open(&root, &path, &text) {
            self.push_output(OutputKind::Error, &format!("LSP: {err}\n"));
            return;
        }
        let (line, character) = lsp::char_index_to_position(&text, cursor);
        self.lsp.complete(&path, line, character);
        self.completion.items.clear();
        self.completion.open = true;
    }

    fn request_definition(&mut self, ctx: &egui::Context) {
        let Some((path, text, cursor)) = self.active_cursor_info(ctx) else {
            self.push_output(
                OutputKind::Info,
                "Abra um arquivo C/C++ para ir à definição.\n",
            );
            return;
        };
        if !lsp::is_c_family(&path) {
            self.push_output(
                OutputKind::Info,
                "Ir para definição via clangd disponível apenas para C/C++.\n",
            );
            return;
        }

        let root = self.lsp_root(&path);
        if let Some(err) = self.lsp.did_open(&root, &path, &text) {
            self.push_output(OutputKind::Error, &format!("LSP: {err}\n"));
            return;
        }
        let (line, character) = lsp::char_index_to_position(&text, cursor);
        self.lsp.definition(&path, line, character);
        self.push_output(OutputKind::Info, "Buscando definição no clangd...\n");
    }

    fn jump_to_position(&mut self, path: PathBuf, line: usize, character: usize) {
        let text = match self.editor.documents.iter().find(|doc| doc.path == path) {
            Some(doc) => doc.text.clone(),
            None => match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(err) => {
                    self.push_output(
                        OutputKind::Error,
                        &format!("Erro ao abrir {}: {err}\n", path.display()),
                    );
                    return;
                }
            },
        };

        let char_index = lsp::position_to_char_index(&text, line, character);
        let (line, column) = Self::cursor_line_col(&text, char_index);
        self.pending_jump = Some((path.clone(), line, column));
        self.request_open_file(path);
    }

    fn poll_lsp(&mut self) {
        for update in self.lsp.poll() {
            match update {
                LspUpdate::Completion(items) => {
                    let empty = items.is_empty();
                    self.completion.items = items;
                    self.completion.open = !self.completion.items.is_empty();
                    if empty {
                        self.push_output(OutputKind::Info, "clangd: nenhuma sugestão.\n");
                    }
                }
                LspUpdate::Definition(locations) => {
                    if let Some(location) = locations.into_iter().next() {
                        self.jump_to_position(location.path, location.line, location.character);
                    } else {
                        self.push_output(OutputKind::Info, "Definição não encontrada.\n");
                    }
                }
                LspUpdate::Error(err) => {
                    self.push_output(OutputKind::Error, &format!("LSP: {err}\n"));
                }
            }
        }
    }

    fn poll_dap(&mut self) {
        for update in self.dap.poll() {
            match update {
                DapUpdate::Status(status) => {
                    self.debug.status = status;
                }
                DapUpdate::Stopped { reason, frames, .. } => {
                    self.debug.paused = true;
                    self.debug.status = reason.clone();
                    self.debug.frames = frames;
                    self.debug.selected_frame = 0;
                    self.debug.scopes.clear();
                    self.debug.children.clear();
                    self.debug.pending_children.clear();
                    self.debug.open = true;

                    let location = self
                        .debug
                        .frames
                        .first()
                        .and_then(|frame| frame.path.clone().map(|path| (path, frame.line)));
                    if let Some((path, line)) = location {
                        self.push_output(
                            OutputKind::Info,
                            &format!(
                                "Depuração parada em {}:{} ({reason}).\n",
                                path.display(),
                                line
                            ),
                        );
                        self.jump_to_position(path, line.saturating_sub(1) as usize, 0);
                    } else {
                        self.push_output(
                            OutputKind::Info,
                            &format!("Depuração parada ({reason}), sem arquivo de origem.\n"),
                        );
                    }
                }
                DapUpdate::Frame { frame_id, scopes } => {
                    let selected = self
                        .debug
                        .frames
                        .get(self.debug.selected_frame)
                        .map(|frame| frame.id);
                    if selected == Some(frame_id) {
                        self.debug.scopes = scopes;
                        self.debug.children.clear();
                        self.debug.pending_children.clear();
                    }
                }
                DapUpdate::Variables {
                    reference,
                    variables,
                } => {
                    self.debug.pending_children.remove(&reference);
                    self.debug.children.insert(reference, variables);
                }
                DapUpdate::Resumed => {
                    self.debug.paused = false;
                    self.debug.status = "executando...".to_string();
                    self.debug.scopes.clear();
                    self.debug.children.clear();
                    self.debug.pending_children.clear();
                    self.push_output(OutputKind::Info, "Depuração: continuando...\n");
                }
                DapUpdate::Output(kind, text) => {
                    self.push_output(kind, &text);
                }
                DapUpdate::Terminated(reason) => {
                    self.debug.paused = false;
                    self.debug.status = format!("encerrada: {reason}");
                    self.debug.frames.clear();
                    self.debug.scopes.clear();
                    self.debug.children.clear();
                    self.debug.pending_children.clear();
                    self.push_output(
                        OutputKind::Info,
                        &format!("Depuração encerrada: {reason}.\n"),
                    );
                }
                DapUpdate::Error(err) => {
                    self.debug.status = err.clone();
                    self.push_output(OutputKind::Error, &format!("DAP: {err}\n"));
                }
            }
        }
    }

    fn toggle_breakpoint(&mut self, ctx: &egui::Context) {
        let Some((path, text, cursor)) = self.active_cursor_info(ctx) else {
            self.push_output(
                OutputKind::Info,
                "Abra um arquivo para adicionar um breakpoint.\n",
            );
            return;
        };
        let (line, _) = Self::cursor_line_col(&text, cursor);
        let Ok(line) = u32::try_from(line) else {
            return;
        };

        let mut removed = false;
        {
            let lines = self.debug_breakpoints.entry(path.clone()).or_default();
            if let Some(position) = lines.iter().position(|item| *item == line) {
                lines.remove(position);
                removed = true;
            } else {
                lines.push(line);
                lines.sort_unstable();
            }
            if lines.is_empty() {
                self.debug_breakpoints.remove(&path);
            }
        }

        self.dap.set_breakpoints(self.debug_breakpoints.clone());
        let action = if removed { "removido" } else { "adicionado" };
        self.push_status_message(
            OutputKind::Info,
            &format!("Breakpoint {action} em {}:{line}.\n", path.display()),
        );
    }

    fn remove_breakpoint(&mut self, path: &Path, line: u32) {
        if let Some(lines) = self.debug_breakpoints.get_mut(path) {
            lines.retain(|item| *item != line);
            if lines.is_empty() {
                self.debug_breakpoints.remove(path);
            }
        }
        self.dap.set_breakpoints(self.debug_breakpoints.clone());
        self.push_status_message(
            OutputKind::Info,
            &format!("Breakpoint removido de {}:{line}.\n", path.display()),
        );
    }

    fn guess_program(&self) -> String {
        let active = self.editor.active_path().map(Path::to_path_buf);
        let stem = active
            .as_ref()
            .and_then(|path| path.file_stem())
            .map(|stem| stem.to_string_lossy().to_string());

        let mut candidates = Vec::new();
        if let Some(workspace) = &self.workspace_dir {
            if let Some(stem) = &stem {
                candidates.push(workspace.join("build").join(stem));
                candidates.push(workspace.join("target/debug").join(stem));
            }
            if let Some(name) = workspace.file_name() {
                let name = name.to_string_lossy().to_string();
                candidates.push(workspace.join("build").join(&name));
                candidates.push(workspace.join("target/debug").join(&name));
            }
        }
        if let Some(active) = &active {
            candidates.push(active.with_extension(""));
        }

        for candidate in &candidates {
            if candidate.is_file() {
                return candidate.display().to_string();
            }
        }

        let mut build_dirs = Vec::new();
        if let Some(workspace) = &self.workspace_dir {
            build_dirs.push(workspace.join("build"));
            build_dirs.push(workspace.join("target/debug"));
        }
        for dir in build_dirs {
            if let Some(found) = Self::find_executable(&dir) {
                return found.display().to_string();
            }
        }

        String::new()
    }

    fn find_executable(dir: &Path) -> Option<PathBuf> {
        let entries = fs::read_dir(dir).ok()?;
        for entry in entries.flatten() {
            let path = entry.path();
            if Self::is_executable(&path) {
                return Some(path);
            }
        }
        None
    }

    #[cfg(unix)]
    fn is_executable(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }

    #[cfg(not(unix))]
    fn is_executable(path: &Path) -> bool {
        path.is_file()
    }

    fn open_program_dialog(&mut self, action: ProgramAction) {
        let previous = match action {
            ProgramAction::Debug => self.last_debug.as_ref(),
            ProgramAction::Run => self.last_run.as_ref(),
        };
        if let Some(config) = previous {
            self.program_dialog = Some(ProgramDialog {
                action,
                program: config.program.display().to_string(),
                args: config.args.join(" "),
            });
            return;
        }
        self.program_dialog = Some(ProgramDialog {
            action,
            program: self.guess_program(),
            args: String::new(),
        });
    }

    fn resolve_program(&self, program: &str) -> Result<PathBuf, String> {
        let program = program.trim();
        if program.is_empty() {
            return Err("Informe o executável.".to_string());
        }

        let mut path = PathBuf::from(program);
        if !path.is_absolute() {
            let base = self
                .workspace_dir
                .clone()
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            path = base.join(path);
        }
        let path = path.canonicalize().unwrap_or(path);
        if !path.is_file() {
            return Err(format!(
                "Executável não encontrado: {}. Compile o projeto antes (Ctrl+B).",
                path.display()
            ));
        }
        Ok(path)
    }

    fn start_debug(&mut self, program: &str, args: &str) -> bool {
        let path = match self.resolve_program(program) {
            Ok(path) => path,
            Err(err) => {
                self.push_output(OutputKind::Error, &format!("{err}\n"));
                return false;
            }
        };

        let cwd = self
            .workspace_dir
            .clone()
            .or_else(|| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        self.launch_debug(LaunchConfig {
            program: path,
            args: dap::split_arguments(args),
            cwd,
        })
    }

    fn launch_debug(&mut self, config: LaunchConfig) -> bool {
        if !self.save_all_dirty() {
            self.push_output(
                OutputKind::Info,
                "Depuração cancelada: não foi possível salvar os arquivos.\n",
            );
            return false;
        }

        match self
            .dap
            .launch(config.clone(), self.debug_breakpoints.clone())
        {
            Ok(()) => {
                let program = config.program.display().to_string();
                self.last_debug = Some(config);
                self.debug = DebugState {
                    open: true,
                    status: format!("iniciando {program}..."),
                    ..DebugState::default()
                };
                self.push_output(OutputKind::Info, &format!("Depurando {program}...\n"));
                true
            }
            Err(err) => {
                self.push_output(OutputKind::Error, &format!("DAP: {err}\n"));
                false
            }
        }
    }

    fn start_last_debug(&mut self) {
        if let Some(config) = self.last_debug.clone() {
            self.launch_debug(config);
        } else {
            self.open_program_dialog(ProgramAction::Debug);
        }
    }

    fn zoom_font(&mut self, delta: i16) {
        let current = i32::from(self.preferences.font_size);
        let next =
            (current + i32::from(delta)).clamp(i32::from(MIN_FONT_SIZE), i32::from(MAX_FONT_SIZE));
        let next = next as u16;
        if next == self.preferences.font_size {
            return;
        }
        self.preferences.font_size = next;
        self.apply_prefs = true;
        self.persist_state();
    }

    fn terminal_cwd(&self) -> PathBuf {
        self.workspace_dir
            .clone()
            .or_else(|| {
                self.editor
                    .active_path()
                    .and_then(|path| path.parent().map(Path::to_path_buf))
            })
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
    }

    fn ensure_terminal(&mut self) -> bool {
        if self.terminal.as_ref().is_some_and(Terminal::is_running) {
            self.bottom_tab = BottomTab::Terminal;
            return true;
        }

        self.terminal = None;
        match Terminal::spawn(self.terminal_cwd(), 100, 30) {
            Ok(terminal) => {
                self.terminal = Some(terminal);
                self.bottom_tab = BottomTab::Terminal;
                self.terminal_focus_requested = true;
                self.push_output(OutputKind::Info, "Terminal aberto.\n");
                true
            }
            Err(err) => {
                self.bottom_tab = BottomTab::Output;
                self.push_output(
                    OutputKind::Error,
                    &format!("Não foi possível abrir o terminal: {err}\n"),
                );
                false
            }
        }
    }

    fn write_terminal_bytes(&mut self, bytes: &[u8]) {
        let Some(terminal) = self.terminal.as_mut() else {
            return;
        };
        if let Err(err) = terminal.write_input(bytes) {
            self.push_output(OutputKind::Error, &format!("Terminal: {err}\n"));
        }
    }

    fn run_in_terminal(&mut self, command: &str, record: bool) {
        let command = command.trim();
        if command.is_empty() {
            return;
        }
        if !self.ensure_terminal() {
            return;
        }
        self.write_terminal_bytes(format!("{command}\r").as_bytes());
        self.bottom_tab = BottomTab::Terminal;
        self.terminal_focus_requested = true;
        if record {
            self.record_command(command);
            self.persist_state();
        }
    }

    fn run_current_command_in_terminal(&mut self) {
        let command = self.command.clone();
        self.run_in_terminal(&command, true);
    }

    fn run_config(&mut self, config: LaunchConfig) -> bool {
        if !self.ensure_terminal() {
            return false;
        }

        let mut parts = vec![Self::shell_quote(&config.program.to_string_lossy())];
        for arg in &config.args {
            parts.push(Self::shell_quote(arg));
        }
        let run = parts.join(" ");
        let command = if config.cwd.is_dir() {
            format!(
                "cd {} && {run}; echo \"[programa encerrado: código $?]\"",
                Self::shell_quote(&config.cwd.to_string_lossy())
            )
        } else {
            format!("{run}; echo \"[programa encerrado: código $?]\"")
        };

        self.last_run = Some(config);
        self.write_terminal_bytes(format!("{command}\r").as_bytes());
        self.record_command(&command);
        self.persist_state();
        self.bottom_tab = BottomTab::Terminal;
        self.terminal_focus_requested = true;
        self.push_output(
            OutputKind::Info,
            &format!("Executando no terminal: {command}\n"),
        );
        true
    }

    fn run_program(&mut self, program: &str, args: &str) -> bool {
        let path = match self.resolve_program(program) {
            Ok(path) => path,
            Err(err) => {
                self.push_output(OutputKind::Error, &format!("{err}\n"));
                return false;
            }
        };
        let cwd = self
            .workspace_dir
            .clone()
            .or_else(|| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        self.run_config(LaunchConfig {
            program: path,
            args: dap::split_arguments(args),
            cwd,
        })
    }

    fn run_last_or_dialog(&mut self) {
        if let Some(config) = self.last_run.clone() {
            self.run_config(config);
        } else {
            self.open_program_dialog(ProgramAction::Run);
        }
    }

    fn debug_continue(&mut self) {
        if self.dap.is_paused() {
            self.dap.continue_execution();
        } else if !self.dap.is_running() {
            self.start_last_debug();
        }
    }

    fn debug_next(&mut self) {
        if self.dap.is_paused() {
            self.dap.next();
        }
    }

    fn debug_step_in(&mut self) {
        if self.dap.is_paused() {
            self.dap.step_in();
        }
    }

    fn debug_step_out(&mut self) {
        if self.dap.is_paused() {
            self.dap.step_out();
        }
    }

    fn stop_debug(&mut self) {
        if !self.dap.is_running() {
            return;
        }
        self.dap.stop();
        self.debug.paused = false;
        self.debug.status = "Depuração parada pelo usuário".to_string();
        self.debug.frames.clear();
        self.debug.scopes.clear();
        self.debug.children.clear();
        self.debug.pending_children.clear();
        self.push_output(OutputKind::Info, "Depuração interrompida.\n");
    }

    fn select_debug_frame(&mut self, index: usize) {
        let Some(frame) = self.debug.frames.get(index).cloned() else {
            return;
        };
        self.debug.selected_frame = index;
        self.debug.scopes.clear();
        self.debug.children.clear();
        self.debug.pending_children.clear();
        self.dap.select_frame(frame.id);
        if let Some(path) = frame.path {
            self.jump_to_position(path, frame.line.saturating_sub(1) as usize, 0);
        }
    }

    fn request_debug_reference(&mut self, reference: i64) {
        if self.debug.pending_children.insert(reference) {
            self.dap.request_variables(reference);
        }
    }

    fn word_prefix_start(chars: &[char], cursor: usize) -> usize {
        let mut start = cursor.min(chars.len());
        while start > 0 {
            let ch = chars[start - 1];
            if ch.is_alphanumeric() || ch == '_' {
                start -= 1;
            } else {
                break;
            }
        }
        start
    }

    fn insert_completion(&mut self, ctx: &egui::Context, insert_text: &str) {
        let Some(idx) = self.editor.active else {
            return;
        };
        let Some(doc) = self.editor.documents.get(idx) else {
            return;
        };
        let path = doc.path.clone();
        let editor_id = Self::editor_id(&path);
        let cursor = egui::TextEdit::load_state(ctx, editor_id)
            .and_then(|state| state.cursor.char_range())
            .map(|range| range.as_sorted_char_range().start.0)
            .unwrap_or_else(|| doc.text.chars().count());

        let mut chars: Vec<char> = doc.text.chars().collect();
        let start = Self::word_prefix_start(&chars, cursor);
        let end = cursor.min(chars.len());
        chars.splice(start..end, insert_text.chars());
        let new_text: String = chars.into_iter().collect();
        let new_cursor = start + insert_text.chars().count();

        let text_for_lsp = if let Some(doc) = self.editor.documents.get_mut(idx) {
            doc.text = new_text;
            doc.dirty = true;
            doc.text.clone()
        } else {
            return;
        };
        self.lsp.did_change(&path, &text_for_lsp);

        if let Some(mut state) = egui::TextEdit::load_state(ctx, editor_id) {
            let range = egui::text::CCursorRange::two(
                egui::text::CCursor::new(new_cursor),
                egui::text::CCursor::new(new_cursor),
            );
            state.cursor.set_char_range(Some(range));
            state.store(ctx, editor_id);
        }
    }

    fn show_completion_window(&mut self, ctx: &egui::Context) {
        if !self.completion.open {
            return;
        }

        let mut open = self.completion.open;
        let mut insert: Option<String> = None;
        egui::Window::new("Completar (clangd)")
            .id(egui::Id::unique("lsp_completion_window"))
            .open(&mut open)
            .default_size([540.0, 320.0])
            .resizable(true)
            .show(ctx, |ui| {
                if self.completion.items.is_empty() {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Consultando clangd...");
                    });
                    return;
                }

                ui.label(format!(
                    "{} sugestão(ões) — clique para inserir",
                    self.completion.items.len()
                ));
                ui.separator();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for item in &self.completion.items {
                            let text = if item.detail.is_empty() {
                                item.label.clone()
                            } else {
                                format!("{}    {}", item.label, item.detail)
                            };
                            if ui.selectable_label(false, text).clicked() {
                                insert = Some(item.insert_text.clone());
                            }
                        }
                    });
            });

        self.completion.open = open;
        if let Some(text) = insert {
            self.insert_completion(ctx, &text);
            self.completion.open = false;
        }
    }

    fn show_diagnostics_window(&mut self, ctx: &egui::Context) {
        if !self.show_diagnostics {
            return;
        }

        let mut open = self.show_diagnostics;
        let mut jump: Option<(PathBuf, usize, usize)> = None;
        egui::Window::new("Diagnósticos (clangd)")
            .id(egui::Id::unique("lsp_diagnostics_window"))
            .open(&mut open)
            .default_size([760.0, 360.0])
            .show(ctx, |ui| {
                let diagnostics = self.lsp.diagnostics();
                if diagnostics.is_empty() {
                    ui.label(
                        "Nenhum diagnóstico publicado. Abra um arquivo C/C++ para o clangd analisar.",
                    );
                    return;
                }

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (path, items) in diagnostics {
                            ui.label(egui::RichText::new(path.display().to_string()).strong());
                            if items.is_empty() {
                                ui.label("  (sem problemas)");
                            }
                            for item in items {
                                let text = format!(
                                    "  {}:{} [{}] {}",
                                    item.line + 1,
                                    item.character + 1,
                                    item.severity.label(),
                                    item.message
                                );
                                if ui.selectable_label(false, text).clicked() {
                                    jump = Some((path.clone(), item.line, item.character));
                                }
                            }
                            ui.separator();
                        }
                    });
            });

        self.show_diagnostics = open;
        if let Some((path, line, character)) = jump {
            self.jump_to_position(path, line, character);
        }
    }

    fn show_debug_window(&mut self, ctx: &egui::Context) {
        if !self.debug.open {
            return;
        }

        let mut open = self.debug.open;
        let mut start = false;
        let mut resume = false;
        let mut next = false;
        let mut step_in = false;
        let mut step_out = false;
        let mut stop = false;
        let mut select_frame: Option<usize> = None;
        let mut jump_breakpoint: Option<(PathBuf, u32)> = None;
        let mut remove_breakpoint: Option<(PathBuf, u32)> = None;
        let mut request_references: Vec<i64> = Vec::new();

        let paused = self.dap.is_paused();
        let running = self.dap.is_running();
        let status = self.debug.status.clone();
        let selected = self.debug.selected_frame;
        let frames = self.debug.frames.clone();
        let scopes = self.debug.scopes.clone();
        let children = self.debug.children.clone();
        let pending_children = self.debug.pending_children.clone();
        let breakpoints: Vec<(PathBuf, Vec<u32>)> = self
            .debug_breakpoints
            .iter()
            .map(|(path, lines)| (path.clone(), lines.clone()))
            .collect();

        egui::Window::new("Depuração")
            .id(egui::Id::unique("dap_debug_window"))
            .open(&mut open)
            .default_size([720.0, 520.0])
            .resizable(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if running {
                        if ui
                            .add_enabled(paused, egui::Button::new("Continuar (F5)"))
                            .clicked()
                        {
                            resume = true;
                        }
                        if ui
                            .add_enabled(paused, egui::Button::new("Próximo (F10)"))
                            .clicked()
                        {
                            next = true;
                        }
                        if ui
                            .add_enabled(paused, egui::Button::new("Entrar (F11)"))
                            .clicked()
                        {
                            step_in = true;
                        }
                        if ui
                            .add_enabled(paused, egui::Button::new("Sair (Shift+F11)"))
                            .clicked()
                        {
                            step_out = true;
                        }
                        if ui.button("Parar (Shift+F5)").clicked() {
                            stop = true;
                        }
                    } else if ui.button("Iniciar depuração...").clicked() {
                        start = true;
                    }
                });
                ui.label(format!("Status: {status}"));
                ui.separator();

                ui.heading("Pilha de chamadas");
                if frames.is_empty() {
                    ui.label("Sem pilha — inicie a depuração e pare em um breakpoint.");
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("debug_frames")
                        .max_height(130.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (index, frame) in frames.iter().enumerate() {
                                let location = frame
                                    .path
                                    .as_ref()
                                    .map(|path| {
                                        let name = path
                                            .file_name()
                                            .map(|name| name.to_string_lossy().to_string())
                                            .unwrap_or_else(|| path.display().to_string());
                                        format!("{name}:{}", frame.line)
                                    })
                                    .unwrap_or_else(|| "sem origem".to_string());
                                let label = format!("{}  —  {location}", frame.name);
                                let response = ui.selectable_label(selected == index, label);
                                if response.clicked() {
                                    select_frame = Some(index);
                                }
                                if let Some(path) = &frame.path {
                                    response.on_hover_text(path.display().to_string());
                                }
                            }
                        });
                }

                ui.separator();
                ui.heading("Variáveis");
                if scopes.is_empty() {
                    ui.label(if paused {
                        "Carregando variáveis..."
                    } else {
                        "As variáveis aparecem quando o programa para."
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("debug_variables")
                        .auto_shrink([false, false])
                        .max_height(210.0)
                        .show(ui, |ui| {
                            for scope in &scopes {
                                egui::CollapsingHeader::new(&scope.scope)
                                    .id_salt(("debug_scope", scope.scope.clone()))
                                    .default_open(true)
                                    .show(ui, |ui| {
                                        if scope.variables.is_empty() {
                                            ui.weak("(sem variáveis)");
                                        }
                                        for variable in &scope.variables {
                                            Self::debug_variable_ui(
                                                ui,
                                                variable,
                                                &children,
                                                &pending_children,
                                                &mut request_references,
                                            );
                                        }
                                    });
                            }
                        });
                }

                ui.separator();
                ui.heading("Breakpoints");
                if breakpoints.is_empty() {
                    ui.label("Nenhum breakpoint. Posicione o cursor e pressione F9.");
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("debug_breakpoints")
                        .max_height(130.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            for (path, lines) in &breakpoints {
                                ui.label(egui::RichText::new(path.display().to_string()).strong());
                                for line in lines {
                                    ui.horizontal(|ui| {
                                        if ui
                                            .selectable_label(false, format!("  linha {line}"))
                                            .clicked()
                                        {
                                            jump_breakpoint = Some((path.clone(), *line));
                                        }
                                        if ui.small_button("x").clicked() {
                                            remove_breakpoint = Some((path.clone(), *line));
                                        }
                                    });
                                }
                            }
                        });
                }
            });

        self.debug.open = open;
        if start {
            self.open_program_dialog(ProgramAction::Debug);
        }
        if resume {
            self.dap.continue_execution();
        }
        if next {
            self.dap.next();
        }
        if step_in {
            self.dap.step_in();
        }
        if step_out {
            self.dap.step_out();
        }
        if stop {
            self.stop_debug();
        }
        if let Some(index) = select_frame {
            self.select_debug_frame(index);
        }
        if let Some((path, line)) = jump_breakpoint {
            self.jump_to_position(path, line.saturating_sub(1) as usize, 0);
        }
        if let Some((path, line)) = remove_breakpoint {
            self.remove_breakpoint(&path, line);
        }
        for reference in request_references {
            self.request_debug_reference(reference);
        }
    }

    fn debug_variable_ui(
        ui: &mut egui::Ui,
        variable: &Variable,
        children: &BTreeMap<i64, Vec<Variable>>,
        pending: &BTreeSet<i64>,
        requests: &mut Vec<i64>,
    ) {
        let type_suffix = variable
            .type_name
            .as_ref()
            .map(|name| format!("  ({name})"))
            .unwrap_or_default();
        let text = format!("{} = {}{type_suffix}", variable.name, variable.value);
        if variable.reference == 0 {
            ui.label(text);
            return;
        }

        egui::CollapsingHeader::new(text)
            .id_salt(("debug_variable", variable.reference, variable.name.clone()))
            .show(ui, |ui| {
                if let Some(list) = children.get(&variable.reference) {
                    if list.is_empty() {
                        ui.weak("(sem filhos)");
                    }
                    for child in list {
                        Self::debug_variable_ui(ui, child, children, pending, requests);
                    }
                } else if pending.contains(&variable.reference) {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("carregando...");
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("carregando...");
                    });
                    requests.push(variable.reference);
                }
            });
    }

    fn show_program_modal(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.program_dialog.clone() else {
            return;
        };
        let action = dialog.action;

        let mut program = dialog.program.clone();
        let mut args = dialog.args.clone();
        let mut start = false;
        let mut cancel = false;

        egui::Modal::new(egui::Id::unique("program_modal")).show(ctx, |ui| {
            ui.set_width(560.0);
            ui.heading(match action {
                ProgramAction::Debug => "Iniciar depuração",
                ProgramAction::Run => "Executar no terminal",
            });
            ui.add_space(8.0);
            ui.label("Executável:");
            ui.add(
                egui::TextEdit::singleline(&mut program)
                    .desired_width(f32::INFINITY)
                    .hint_text("ex: build/meu_programa"),
            );
            if ui.button("Usar executável compilado").clicked() {
                program = self.guess_program();
            }
            ui.label("Argumentos:");
            ui.add(
                egui::TextEdit::singleline(&mut args)
                    .desired_width(f32::INFINITY)
                    .hint_text("ex: 10 20 --verbose"),
            );
            ui.add_space(6.0);
            ui.label(match action {
                ProgramAction::Debug => {
                    "Dica: compile o projeto antes (Ctrl+B) e adicione breakpoints com F9."
                }
                ProgramAction::Run => {
                    "O programa será executado no terminal integrado; compile antes (Ctrl+B)."
                }
            });
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui
                    .button(match action {
                        ProgramAction::Debug => "Depurar",
                        ProgramAction::Run => "Executar",
                    })
                    .clicked()
                {
                    start = true;
                }
                if ui.button("Cancelar").clicked() {
                    cancel = true;
                }
            });
        });

        if let Some(current) = self.program_dialog.as_mut() {
            current.program = program.clone();
            current.args = args.clone();
        }

        if start {
            let started = match action {
                ProgramAction::Debug => self.start_debug(&program, &args),
                ProgramAction::Run => self.run_program(&program, &args),
            };
            if started {
                self.program_dialog = None;
            }
        } else if cancel {
            self.program_dialog = None;
        }
    }

    fn show_build_config_modal(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.build_config_dialog.clone() else {
            return;
        };

        let mut name = dialog.name.clone();
        let mut command = dialog.command.clone();
        let mut save = false;
        let mut cancel = false;

        egui::Modal::new(egui::Id::unique("build_config_modal")).show(ctx, |ui| {
            ui.set_width(540.0);
            ui.heading("Configuração de build");
            ui.add_space(8.0);
            ui.label("Nome:");
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(f32::INFINITY));
            ui.label("Comando:");
            ui.add(
                egui::TextEdit::singleline(&mut command)
                    .desired_width(f32::INFINITY)
                    .hint_text("ex: cmake --build build"),
            );
            if let Some(folder) = &dialog.folder {
                ui.label(format!("Pasta: {}", folder.display()));
            }
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button("Salvar").clicked() {
                    save = true;
                }
                if ui.button("Cancelar").clicked() {
                    cancel = true;
                }
            });
        });

        if let Some(current) = self.build_config_dialog.as_mut() {
            current.name = name.clone();
            current.command = command.clone();
        }

        if save {
            let updated = BuildConfigDialog {
                name,
                command,
                folder: dialog.folder,
            };
            self.save_build_config(&updated);
        } else if cancel {
            self.build_config_dialog = None;
        }
    }

    fn show_file_dialog_modal(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.file_dialog.clone() else {
            return;
        };

        let modal = egui::Modal::new(egui::Id::unique("file_dialog_modal"));
        let response = modal.show(ctx, |ui| {
            ui.set_width(420.0);
            match &dialog {
                FileDialogState::NewFile { name } => {
                    ui.heading("Novo arquivo");
                    ui.add_space(8.0);
                    let mut name = name.clone();
                    ui.label("Nome do arquivo:");
                    ui.text_edit_singleline(&mut name);
                    ui.add_space(12.0);
                    let mut action = None;
                    ui.horizontal(|ui| {
                        if ui.button("Criar").clicked() {
                            action = Some(("create", name.clone()));
                        }
                        if ui.button("Cancelar").clicked() {
                            action = Some(("cancel", String::new()));
                        }
                    });
                    (action, Some(name))
                }
                FileDialogState::Rename { idx: _, name } => {
                    ui.heading("Renomear arquivo");
                    ui.add_space(8.0);
                    let mut name = name.clone();
                    ui.label("Novo nome:");
                    ui.text_edit_singleline(&mut name);
                    ui.add_space(12.0);
                    let mut action = None;
                    ui.horizontal(|ui| {
                        if ui.button("Renomear").clicked() {
                            action = Some(("rename", name.clone()));
                        }
                        if ui.button("Cancelar").clicked() {
                            action = Some(("cancel", String::new()));
                        }
                    });
                    (action, Some(name))
                }
                FileDialogState::DeleteConfirm { idx } => {
                    let path = self
                        .editor
                        .documents
                        .get(*idx)
                        .map(|d| d.path.display().to_string())
                        .unwrap_or_default();
                    ui.heading("Excluir arquivo");
                    ui.add_space(8.0);
                    ui.label(format!(
                        "Excluir \"{path}\"? Esta ação não pode ser desfeita."
                    ));
                    ui.add_space(12.0);
                    let mut action = None;
                    ui.horizontal(|ui| {
                        if ui.button("Excluir").clicked() {
                            action = Some(("delete", String::new()));
                        }
                        if ui.button("Cancelar").clicked() {
                            action = Some(("cancel", String::new()));
                        }
                    });
                    (action, None)
                }
                FileDialogState::ExternalChange { idx } => {
                    let path = self
                        .editor
                        .documents
                        .get(*idx)
                        .map(|d| d.path.display().to_string())
                        .unwrap_or_default();
                    ui.heading("Arquivo alterado no disco");
                    ui.add_space(8.0);
                    ui.label(format!(
                        "O arquivo \"{path}\" foi modificado fora da IDE. O que deseja fazer?"
                    ));
                    ui.add_space(12.0);
                    let mut action = None;
                    ui.horizontal(|ui| {
                        if ui.button("Sobrescrever").clicked() {
                            action = Some(("overwrite", String::new()));
                        }
                        if ui.button("Recarregar").clicked() {
                            action = Some(("reload", String::new()));
                        }
                        if ui.button("Cancelar").clicked() {
                            action = Some(("cancel", String::new()));
                        }
                    });
                    (action, None)
                }
            }
        });

        let (action, updated_name) = response.inner;
        if let Some(name) = updated_name {
            match &mut self.file_dialog {
                Some(FileDialogState::NewFile { name: n }) => *n = name,
                Some(FileDialogState::Rename { name: n, .. }) => *n = name,
                _ => {}
            }
        }

        if let Some((action, name)) = action {
            match (action, dialog) {
                ("cancel", _) => self.file_dialog = None,
                ("create", FileDialogState::NewFile { .. }) => {
                    self.create_new_file(&name);
                }
                ("rename", FileDialogState::Rename { idx, .. }) => {
                    self.rename_file(idx, &name);
                }
                ("delete", FileDialogState::DeleteConfirm { idx }) => {
                    self.delete_file(idx);
                }
                ("overwrite", FileDialogState::ExternalChange { idx }) => {
                    self.file_dialog = None;
                    self.save_document_force(idx);
                }
                ("reload", FileDialogState::ExternalChange { idx }) => {
                    self.reload_document_from_disk(idx);
                }
                _ => {}
            }
        }
    }

    fn create_new_file(&mut self, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            self.push_output(OutputKind::Error, "Nome de arquivo vazio.\n");
            return;
        }
        let Some(dir) = self.workspace_dir.clone() else {
            self.push_output(
                OutputKind::Error,
                "Abra uma pasta antes de criar arquivos.\n",
            );
            return;
        };
        let path = dir.join(name);
        if path.exists() {
            self.push_output(
                OutputKind::Error,
                &format!("Arquivo já existe: {}\n", path.display()),
            );
            return;
        }
        match fs::write(&path, "") {
            Ok(()) => {
                self.file_dialog = None;
                self.refresh_file_tree();
                self.open_file_now(path.clone());
                self.push_output(
                    OutputKind::Info,
                    &format!("Arquivo criado: {}\n", path.display()),
                );
            }
            Err(err) => self.push_output(
                OutputKind::Error,
                &format!("Erro ao criar arquivo: {err}\n"),
            ),
        }
    }

    fn rename_file(&mut self, idx: usize, new_name: &str) {
        let new_name = new_name.trim();
        if new_name.is_empty() {
            self.push_output(OutputKind::Error, "Nome de arquivo vazio.\n");
            return;
        }
        let Some(doc) = self.editor.documents.get(idx) else {
            return;
        };
        let old_path = doc.path.clone();
        let Some(parent) = old_path.parent() else {
            return;
        };
        let new_path = parent.join(new_name);
        if new_path == old_path {
            self.file_dialog = None;
            return;
        }
        if new_path.exists() {
            self.push_output(
                OutputKind::Error,
                &format!("Destino já existe: {}\n", new_path.display()),
            );
            return;
        }
        let text = doc.text.clone();
        self.lsp.did_close(&old_path);
        match fs::rename(&old_path, &new_path) {
            Ok(()) => {
                if let Some(doc) = self.editor.documents.get_mut(idx) {
                    doc.path = new_path.clone();
                }
                if lsp::is_c_family(&new_path) {
                    let root = self.lsp_root(&new_path);
                    if let Some(err) = self.lsp.did_open(&root, &new_path, &text) {
                        self.push_output(OutputKind::Error, &format!("LSP: {err}\n"));
                    }
                }
                self.file_dialog = None;
                self.refresh_file_tree();
                self.push_output(
                    OutputKind::Info,
                    &format!(
                        "Renomeado: {} -> {}\n",
                        old_path.display(),
                        new_path.display()
                    ),
                );
            }
            Err(err) => self.push_output(OutputKind::Error, &format!("Erro ao renomear: {err}\n")),
        }
    }

    fn delete_file(&mut self, idx: usize) {
        let Some(doc) = self.editor.documents.get(idx) else {
            return;
        };
        let path = doc.path.clone();
        match fs::remove_file(&path) {
            Ok(()) => {
                self.lsp.did_close(&path);
                self.editor.close(idx);
                self.file_dialog = None;
                self.refresh_file_tree();
                self.push_output(OutputKind::Info, &format!("Excluído: {}\n", path.display()));
            }
            Err(err) => self.push_output(OutputKind::Error, &format!("Erro ao excluir: {err}\n")),
        }
    }

    fn reload_document_from_disk(&mut self, idx: usize) {
        let Some(doc) = self.editor.documents.get(idx) else {
            return;
        };
        let path = doc.path.clone();
        match fs::read_to_string(&path) {
            Ok(content) => {
                let disk_modified = fs::metadata(&path).and_then(|m| m.modified()).ok();
                self.lsp.did_change(&path, &content);
                if let Some(doc) = self.editor.documents.get_mut(idx) {
                    doc.text = content;
                    doc.dirty = false;
                    doc.disk_modified = disk_modified;
                }
                self.file_dialog = None;
                self.push_output(
                    OutputKind::Info,
                    &format!("Recarregado: {}\n", path.display()),
                );
            }
            Err(err) => {
                self.push_output(
                    OutputKind::Error,
                    &format!("Erro ao recarregar arquivo: {err}\n"),
                );
            }
        }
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
            ui.label("Há alterações não salvas. O que você deseja fazer?");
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
                let saved = match &action {
                    PendingAction::CloseTab(idx) => self.save_document(*idx),
                    _ => self.save_all_dirty(),
                };
                if saved {
                    self.pending_action = None;
                    self.execute_action(action);
                }
            }
            Some("discard") => {
                match &action {
                    PendingAction::CloseTab(idx) => {
                        if let Some(doc) = self.editor.documents.get_mut(*idx) {
                            doc.dirty = false;
                        }
                    }
                    _ => {
                        for doc in &mut self.editor.documents {
                            doc.dirty = false;
                        }
                    }
                }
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

    fn terminal_focus_id() -> egui::Id {
        egui::Id::unique("rustide_terminal_screen")
    }

    fn clear_output(&mut self) {
        self.output.clear();
        self.output_bytes = 0;
    }

    fn output_tab_ui(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            if ui.button("Limpar").clicked() {
                self.clear_output();
            }
            let running = self.process.is_some();
            if ui
                .add_enabled(!running, egui::Button::new("Compilar projeto"))
                .clicked()
            {
                self.compile_project();
            }
            if ui
                .add_enabled(!running, egui::Button::new("Compilar arquivo"))
                .clicked()
            {
                self.compile_active_file();
            }
            if !self.command_history.is_empty() {
                let history = self.command_history.clone();
                egui::ComboBox::from_id_salt("command_history")
                    .selected_text("Histórico")
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        for item in &history {
                            if ui.selectable_label(false, item).clicked() {
                                self.command = item.clone();
                            }
                        }
                    });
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
            if ui
                .add_enabled(
                    !self.command.trim().is_empty(),
                    egui::Button::new("No terminal"),
                )
                .clicked()
            {
                self.run_current_command_in_terminal();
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
    }

    fn terminal_ui(&mut self, ui: &mut egui::Ui) {
        let Some(terminal) = self.terminal.as_mut() else {
            ui.horizontal(|ui| {
                ui.label("Nenhum terminal aberto.");
                if ui.button("Abrir terminal").clicked() {
                    self.ensure_terminal();
                }
            });
            return;
        };

        let running = terminal.is_running();
        let shell = terminal.shell().to_string();
        let cwd = terminal.cwd().display().to_string();
        let mut reopen = false;
        let mut close = false;

        ui.horizontal(|ui| {
            if ui.button("Novo").clicked() {
                reopen = true;
            }
            if ui.button("Limpar").clicked() {
                terminal.clear();
            }
            if ui
                .add_enabled(running, egui::Button::new("Encerrar"))
                .clicked()
            {
                close = true;
            }
            ui.separator();
            ui.label(format!("{shell} — {cwd}"));
            ui.separator();
            if running {
                ui.label("em execução");
            } else {
                ui.colored_label(ui.visuals().error_fg_color, "encerrado");
                if ui.button("Reabrir").clicked() {
                    reopen = true;
                }
            }
        });
        ui.separator();

        let focus_id = Self::terminal_focus_id();
        if self.terminal_focus_requested {
            ui.ctx().memory_mut(|m| m.request_focus(focus_id));
            self.terminal_focus_requested = false;
        }

        let rect = ui.available_rect_before_wrap();
        let response = ui.interact(rect, focus_id, egui::Sense::click());
        if response.clicked() {
            ui.ctx().memory_mut(|m| m.request_focus(focus_id));
        }
        let click_outside = ui.input(|i| {
            i.pointer.any_click()
                && i.pointer
                    .interact_pos()
                    .is_some_and(|pos| !rect.contains(pos))
        });
        if click_outside {
            ui.ctx().memory_mut(|m| m.surrender_focus(focus_id));
        }
        let focused = ui.ctx().memory(|m| m.has_focus(focus_id));

        let mut input = Vec::new();
        if focused {
            let modifiers = ui.input(|i| i.modifiers);
            ui.input_mut(|i| {
                i.events.retain(|event| match event {
                    egui::Event::Text(text) => {
                        if !(modifiers.ctrl || modifiers.command) || modifiers.alt {
                            input.extend_from_slice(text.as_bytes());
                        }
                        false
                    }
                    egui::Event::Paste(text) => {
                        input.extend_from_slice(text.as_bytes());
                        false
                    }
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => {
                        if let Some(bytes) = Self::terminal_key(*key, *modifiers) {
                            input.extend_from_slice(&bytes);
                        }
                        false
                    }
                    egui::Event::Key { .. } => false,
                    _ => true,
                });
            });
        }

        let font_id = egui::TextStyle::Monospace.resolve(ui.style());
        let char_width = ui
            .ctx()
            .fonts_mut(|f| f.glyph_width(&font_id, 'M'))
            .max(1.0);
        let row_height = ui.ctx().fonts_mut(|f| f.row_height(&font_id)).max(1.0);
        let cols = (rect.width() / char_width).floor().clamp(20.0, 500.0) as u16;
        let rows = (rect.height() / row_height).floor().clamp(5.0, 200.0) as u16;
        terminal.resize(cols, rows);

        let text = terminal.display_text(2000);
        let color = ui.visuals().text_color();
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
            egui::ScrollArea::both()
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(text).monospace().color(color))
                            .selectable(false)
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                });
        });

        let error = if input.is_empty() {
            None
        } else {
            terminal.write_input(&input).err()
        };

        if close {
            self.terminal = None;
            self.terminal_focused = false;
            self.terminal_focus_requested = false;
            self.bottom_tab = BottomTab::Output;
        } else if reopen {
            self.terminal = None;
            self.ensure_terminal();
        }
        if let Some(err) = error {
            self.push_output(OutputKind::Error, &format!("Terminal: {err}\n"));
        }
    }

    fn terminal_key(key: egui::Key, modifiers: egui::Modifiers) -> Option<Vec<u8>> {
        use egui::Key;
        if modifiers.ctrl || modifiers.command {
            let control = match key {
                Key::A => 0x01,
                Key::B => 0x02,
                Key::C => 0x03,
                Key::D => 0x04,
                Key::E => 0x05,
                Key::F => 0x06,
                Key::G => 0x07,
                Key::H => 0x08,
                Key::I => 0x09,
                Key::J => 0x0a,
                Key::K => 0x0b,
                Key::L => 0x0c,
                Key::M => 0x0d,
                Key::N => 0x0e,
                Key::O => 0x0f,
                Key::P => 0x10,
                Key::Q => 0x11,
                Key::R => 0x12,
                Key::S => 0x13,
                Key::T => 0x14,
                Key::U => 0x15,
                Key::V => 0x16,
                Key::W => 0x17,
                Key::X => 0x18,
                Key::Y => 0x19,
                Key::Z => 0x1a,
                Key::Space => 0x00,
                _ => return None,
            };
            return Some(vec![control]);
        }

        let bytes: &[u8] = match key {
            Key::Enter => b"\r",
            Key::Backspace => b"\x7f",
            Key::Tab if modifiers.shift => b"\x1b[Z",
            Key::Tab => b"\t",
            Key::Escape => b"\x1b",
            Key::ArrowUp => b"\x1b[A",
            Key::ArrowDown => b"\x1b[B",
            Key::ArrowRight => b"\x1b[C",
            Key::ArrowLeft => b"\x1b[D",
            Key::Home => b"\x1b[H",
            Key::End => b"\x1b[F",
            Key::Insert => b"\x1b[2~",
            Key::Delete => b"\x1b[3~",
            Key::PageUp => b"\x1b[5~",
            Key::PageDown => b"\x1b[6~",
            Key::F1 => b"\x1bOP",
            Key::F2 => b"\x1bOQ",
            Key::F3 => b"\x1bOR",
            Key::F4 => b"\x1bOS",
            Key::F5 => b"\x1b[15~",
            Key::F6 => b"\x1b[17~",
            Key::F7 => b"\x1b[18~",
            Key::F8 => b"\x1b[19~",
            Key::F9 => b"\x1b[20~",
            Key::F10 => b"\x1b[21~",
            Key::F11 => b"\x1b[23~",
            Key::F12 => b"\x1b[24~",
            _ => return None,
        };
        Some(bytes.to_vec())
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
        self.terminal_focused = self.bottom_tab == BottomTab::Terminal
            && self.terminal.as_ref().is_some_and(Terminal::is_running)
            && ctx.memory(|m| m.has_focus(Self::terminal_focus_id()));
        if self.apply_prefs {
            self.apply_preferences(ctx);
        }
        self.poll_process();
        if self.process.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }

        self.poll_lsp();
        if self.lsp.is_running() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        self.poll_dap();
        if self.dap.is_running() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        if let Some(terminal) = self.terminal.as_mut() {
            if terminal.poll() {
                ctx.request_repaint();
            }
            if terminal.is_running() {
                ctx.request_repaint_after(Duration::from_millis(30));
            }
        }

        if self.close_confirmed {
            self.lsp.stop();
            self.dap.stop();
            self.persist_state();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        if ctx.input(|i| i.viewport().close_requested()) {
            if self.editor.any_dirty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                if self.pending_action.is_none() {
                    self.pending_action = Some(PendingAction::CloseApp);
                }
            } else {
                self.persist_state();
            }
        }

        if self.pending_action.is_none() {
            self.handle_shortcuts(ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::Panel::top("menu_bar").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("Arquivo", |ui| {
                    if ui.button("Abrir pasta... (Ctrl+O)").clicked() {
                        self.open_folder();
                        ui.close();
                    }
                    if ui.button("Salvar (Ctrl+S)").clicked() {
                        self.save_file();
                        ui.close();
                    }
                    if ui.button("Salvar como...").clicked() {
                        self.save_file_as();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Novo arquivo...").clicked() {
                        self.new_file_dialog();
                        ui.close();
                    }
                    if ui.button("Renomear...").clicked() {
                        self.rename_active_dialog();
                        ui.close();
                    }
                    if ui.button("Excluir...").clicked() {
                        self.delete_active_dialog();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Fechar aba (Ctrl+W)").clicked() {
                        if let Some(idx) = self.editor.active {
                            self.request_close_tab(idx);
                        }
                        ui.close();
                    }
                });

                ui.menu_button("Buscar", |ui| {
                    if ui.button("Buscar no arquivo (Ctrl+F)").clicked() {
                        self.find.open = true;
                        ui.close();
                    }
                    if ui.button("Buscar no projeto (Ctrl+Shift+F)").clicked() {
                        self.project_search.open = true;
                        ui.close();
                    }
                });

                ui.menu_button("Compilar", |ui| {
                    if ui.button("Compilar projeto (Ctrl+B)").clicked() {
                        self.compile_project();
                        ui.close();
                    }
                    if ui.button("Compilar arquivo atual (Ctrl+Shift+B)").clicked() {
                        self.compile_active_file();
                        ui.close();
                    }

                    let configs = self.visible_build_configs();
                    ui.separator();
                    if configs.is_empty() {
                        ui.label("Nenhuma configuração salva para esta pasta.");
                    } else {
                        for config in &configs {
                            if ui.button(format!("Build: {}", config.name)).clicked() {
                                self.run_build_config(config.clone());
                                ui.close();
                            }
                        }
                    }
                    ui.separator();
                    if ui.button("Salvar comando como configuração...").clicked() {
                        self.open_build_config_dialog();
                        ui.close();
                    }
                    if !configs.is_empty() {
                        ui.menu_button("Remover configuração", |ui| {
                            for config in &configs {
                                if ui.button(&config.name).clicked() {
                                    self.remove_build_config(&config.name, &config.folder);
                                    ui.close();
                                }
                            }
                        });
                    }
                });

                ui.menu_button("Executar", |ui| {
                    if ui
                        .button("Executar programa no terminal (Ctrl+F5)")
                        .clicked()
                    {
                        self.run_last_or_dialog();
                        ui.close();
                    }
                    if ui.button("Escolher programa/argumentos...").clicked() {
                        self.open_program_dialog(ProgramAction::Run);
                        ui.close();
                    }
                    if ui
                        .add_enabled(
                            !self.command.trim().is_empty(),
                            egui::Button::new("Executar comando atual no terminal"),
                        )
                        .clicked()
                    {
                        self.run_current_command_in_terminal();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Abrir terminal").clicked() {
                        self.ensure_terminal();
                        ui.close();
                    }
                    if ui.button("Limpar terminal").clicked() {
                        if let Some(terminal) = self.terminal.as_mut() {
                            terminal.clear();
                        }
                        ui.close();
                    }
                    if ui
                        .add_enabled(
                            self.terminal.is_some(),
                            egui::Button::new("Encerrar terminal"),
                        )
                        .clicked()
                    {
                        self.terminal = None;
                        self.terminal_focused = false;
                        self.bottom_tab = BottomTab::Output;
                        ui.close();
                    }
                });

                ui.menu_button("Depurar", |ui| {
                    let paused = self.dap.is_paused();
                    let running = self.dap.is_running();
                    let f5_label = if paused {
                        "Continuar (F5)"
                    } else {
                        "Iniciar depuração (F5)"
                    };
                    if ui.button(f5_label).clicked() {
                        self.debug_continue();
                        ui.close();
                    }
                    if ui
                        .add_enabled(paused, egui::Button::new("Próximo (F10)"))
                        .clicked()
                    {
                        self.debug_next();
                        ui.close();
                    }
                    if ui
                        .add_enabled(paused, egui::Button::new("Entrar (F11)"))
                        .clicked()
                    {
                        self.debug_step_in();
                        ui.close();
                    }
                    if ui
                        .add_enabled(paused, egui::Button::new("Sair (Shift+F11)"))
                        .clicked()
                    {
                        self.debug_step_out();
                        ui.close();
                    }
                    if ui
                        .add_enabled(running, egui::Button::new("Parar (Shift+F5)"))
                        .clicked()
                    {
                        self.stop_debug();
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Iniciar com programa/argumentos...").clicked() {
                        self.open_program_dialog(ProgramAction::Debug);
                        ui.close();
                    }
                    if ui.button("Alternar breakpoint (F9)").clicked() {
                        let ctx = ui.ctx().clone();
                        self.toggle_breakpoint(&ctx);
                        ui.close();
                    }
                    if ui.button("Janela de depuração").clicked() {
                        self.debug.open = true;
                        ui.close();
                    }
                });

                ui.menu_button("LSP", |ui| {
                    if ui.button("Completar (Ctrl+Espaço)").clicked() {
                        let ctx = ui.ctx().clone();
                        self.request_completion(&ctx);
                        ui.close();
                    }
                    if ui.button("Ir para definição (F12)").clicked() {
                        let ctx = ui.ctx().clone();
                        self.request_definition(&ctx);
                        ui.close();
                    }
                    ui.separator();
                    if ui.button("Diagnósticos").clicked() {
                        self.show_diagnostics = true;
                        ui.close();
                    }
                    if ui.button("Reiniciar clangd").clicked() {
                        self.lsp.stop();
                        self.push_output(
                            OutputKind::Info,
                            "clangd encerrado; será iniciado ao abrir um arquivo C/C++.\n",
                        );
                        ui.close();
                    }
                });

                ui.menu_button("Plugins", |ui| {
                    if ui.button("Recarregar plugins").clicked() {
                        self.reload_plugins(true);
                        ui.close();
                    }
                    if ui.button("Abrir pasta de plugins do usuário").clicked() {
                        if let Some(dir) = plugin::user_plugin_dir() {
                            if let Err(err) = std::fs::create_dir_all(&dir) {
                                self.push_output(
                                    OutputKind::Error,
                                    &format!("Não foi possível criar {}: {err}\n", dir.display()),
                                );
                            } else {
                                let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
                                self.push_output(
                                    OutputKind::Info,
                                    &format!("Pasta de plugins: {}\n", dir.display()),
                                );
                            }
                        }
                        ui.close();
                    }
                    ui.separator();
                    if self.plugins.is_empty() {
                        ui.label("Nenhum plugin encontrado.");
                        ui.label(
                            "Coloque manifests .json em plugins/ ou ~/.config/rustide/plugins/",
                        );
                    } else {
                        let plugins = self.plugins.clone();
                        for (index, plugin) in plugins.iter().enumerate() {
                            let label = if plugin.description.is_empty() {
                                plugin.name.clone()
                            } else {
                                format!("{} — {}", plugin.name, plugin.description)
                            };
                            if ui.button(label).clicked() {
                                self.run_plugin(index);
                                ui.close();
                            }
                        }
                    }
                });

                ui.menu_button("Preferências", |ui| {
                    let before = self.preferences;
                    ui.label("Tema:");
                    ui.radio_value(&mut self.preferences.theme, ThemeChoice::System, "Sistema");
                    ui.radio_value(&mut self.preferences.theme, ThemeChoice::Dark, "Escuro");
                    ui.radio_value(&mut self.preferences.theme, ThemeChoice::Light, "Claro");
                    ui.separator();
                    ui.label("Zoom: Ctrl++ para aumentar, Ctrl+- para diminuir");
                    ui.horizontal(|ui| {
                        if ui.button("−").clicked() {
                            self.zoom_font(-1);
                        }
                        ui.label(format!("{}", self.preferences.font_size));
                        if ui.button("+").clicked() {
                            self.zoom_font(1);
                        }
                    });
                    ui.add(
                        egui::Slider::new(
                            &mut self.preferences.font_size,
                            MIN_FONT_SIZE..=MAX_FONT_SIZE,
                        )
                        .step_by(1.0),
                    );
                    if self.preferences != before {
                        self.apply_prefs = true;
                        self.persist_state();
                    }
                });

                ui.menu_button("Ajuda", |ui| {
                    ui.label("RustIDE - protótipo inicial");
                });
            });
        });

        egui::Panel::bottom("status_bar").show(ui, |ui| {
            self.status_bar_ui(ui);
        });

        egui::Panel::bottom("output_panel")
            .resizable(true)
            .default_size(220.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let output = self.bottom_tab == BottomTab::Output;
                    if ui.selectable_label(output, "Saída").clicked() {
                        self.bottom_tab = BottomTab::Output;
                        ui.ctx()
                            .memory_mut(|m| m.surrender_focus(Self::terminal_focus_id()));
                    }
                    let terminal = self.bottom_tab == BottomTab::Terminal;
                    if ui.selectable_label(terminal, "Terminal").clicked() && !terminal {
                        self.ensure_terminal();
                    }
                    ui.separator();
                    ui.label(
                        egui::RichText::new(
                            "Ctrl++ / Ctrl+- ajustam a fonte; Ctrl+F5 executa no terminal",
                        )
                        .weak(),
                    );
                });
                ui.separator();
                match self.bottom_tab {
                    BottomTab::Output => self.output_tab_ui(ui),
                    BottomTab::Terminal => self.terminal_ui(ui),
                }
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
                    let selected = self.editor.active_path().map(|p| p.to_path_buf());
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
            let mut activate: Option<usize> = None;
            let mut close: Option<usize> = None;

            ui.horizontal_wrapped(|ui| {
                for (idx, doc) in self.editor.documents.iter().enumerate() {
                    let name = doc
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| doc.path.display().to_string());
                    let label = if doc.dirty { format!("{name} *") } else { name };
                    let selected = self.editor.active == Some(idx);
                    if ui.selectable_label(selected, label).clicked() {
                        activate = Some(idx);
                    }
                    if ui.small_button("x").clicked() {
                        close = Some(idx);
                    }
                    ui.separator();
                }
            });

            if let Some(idx) = activate {
                self.editor.active = Some(idx);
            }
            if let Some(idx) = close {
                self.request_close_tab(idx);
            }

            ui.heading(self.editor.title());
            ui.separator();

            let mut find_action: Option<&str> = None;
            if self.find.open {
                ui.horizontal(|ui| {
                    ui.label("Buscar:");
                    ui.add(egui::TextEdit::singleline(&mut self.find.query).desired_width(180.0));
                    ui.label("Substituir:");
                    ui.add(egui::TextEdit::singleline(&mut self.find.replace).desired_width(180.0));
                    ui.checkbox(&mut self.find.case_sensitive, "Aa");
                    if ui.button("Anterior").clicked() {
                        find_action = Some("prev");
                    }
                    if ui.button("Próximo").clicked() {
                        find_action = Some("next");
                    }
                    if ui.button("Substituir").clicked() {
                        find_action = Some("replace");
                    }
                    if ui.button("Todos").clicked() {
                        find_action = Some("replace_all");
                    }
                    if ui.button("Fechar").clicked() {
                        self.find.open = false;
                    }
                });
                if !self.find.status.is_empty() {
                    ui.label(&self.find.status);
                }
                ui.separator();
            }

            egui::ScrollArea::both().show(ui, |ui| {
                if let Some(idx) = self.editor.active {
                    let pending_jump = self.pending_jump.take();
                    let jump_here = pending_jump.as_ref().and_then(|(p, line, col)| {
                        if self.editor.documents.get(idx).is_some_and(|d| &d.path == p) {
                            Some((*line, *col))
                        } else {
                            None
                        }
                    });
                    if pending_jump.is_some() && jump_here.is_none() {
                        self.pending_jump = pending_jump;
                    }

                    if let Some(doc) = self.editor.documents.get_mut(idx) {
                        let editor_id = Self::editor_id(&doc.path);
                        let path_str = doc.path.display().to_string();
                        let mut layouter =
                            |ui: &egui::Ui, text: &dyn egui::TextBuffer, wrap_width: f32| {
                                let job = crate::highlight::highlight(
                                    ui,
                                    text.as_str(),
                                    &path_str,
                                    wrap_width,
                                );
                                ui.fonts_mut(|f| f.layout_job(job))
                            };
                        let mut output = egui::TextEdit::multiline(&mut doc.text)
                            .id(editor_id)
                            .font(egui::TextStyle::Monospace)
                            .code_editor()
                            .layouter(&mut layouter)
                            .desired_width(f32::INFINITY)
                            .desired_rows(30)
                            .show(ui);
                        if output.response.changed() {
                            doc.dirty = true;
                            self.lsp.did_change(&doc.path, &doc.text);
                        }

                        if let Some((line, col)) = jump_here {
                            let pos = Self::line_col_to_char_index(&doc.text, line, col);
                            let range = egui::text::CCursorRange::two(
                                egui::text::CCursor::new(pos),
                                egui::text::CCursor::new(pos),
                            );
                            output.state.cursor.set_char_range(Some(range));
                            output.state.clone().store(ui.ctx(), editor_id);
                        }

                        if let Some(action) = find_action {
                            let matches = Self::compute_find_matches(
                                &doc.text,
                                &self.find.query,
                                self.find.case_sensitive,
                            );
                            let cursor = output
                                .state
                                .cursor
                                .char_range()
                                .map(|r| r.primary.index.0)
                                .unwrap_or(0);
                            match action {
                                "next" | "prev" => {
                                    if matches.is_empty() {
                                        self.find.status = "Nenhuma ocorrência.".to_string();
                                    } else {
                                        let pos = if action == "next" {
                                            matches
                                                .iter()
                                                .position(|(s, _)| *s > cursor)
                                                .unwrap_or(0)
                                        } else {
                                            matches
                                                .iter()
                                                .rposition(|(s, _)| *s < cursor)
                                                .unwrap_or(matches.len() - 1)
                                        };
                                        let (s, e) = matches[pos];
                                        let range = egui::text::CCursorRange::two(
                                            egui::text::CCursor::new(s),
                                            egui::text::CCursor::new(e),
                                        );
                                        output.state.cursor.set_char_range(Some(range));
                                        output.state.store(ui.ctx(), editor_id);
                                        self.find.status = format!("{}/{}", pos + 1, matches.len());
                                    }
                                }
                                "replace" => {
                                    if let Some((s, e)) = matches
                                        .iter()
                                        .find(|(s, e)| *s <= cursor && cursor <= *e)
                                        .copied()
                                        .or_else(|| matches.first().copied())
                                    {
                                        let mut chars: Vec<char> = doc.text.chars().collect();
                                        chars.splice(s..e, self.find.replace.chars());
                                        doc.text = chars.into_iter().collect();
                                        doc.dirty = true;
                                        let new_end = s + self.find.replace.chars().count();
                                        let range = egui::text::CCursorRange::two(
                                            egui::text::CCursor::new(s),
                                            egui::text::CCursor::new(new_end),
                                        );
                                        output.state.cursor.set_char_range(Some(range));
                                        output.state.store(ui.ctx(), editor_id);
                                        self.find.status = "Substituído 1 ocorrência.".to_string();
                                    } else {
                                        self.find.status = "Nenhuma ocorrência.".to_string();
                                    }
                                }
                                "replace_all" => {
                                    if matches.is_empty() {
                                        self.find.status = "Nenhuma ocorrência.".to_string();
                                    } else {
                                        let mut chars: Vec<char> = doc.text.chars().collect();
                                        for (s, e) in matches.iter().rev() {
                                            chars.splice(*s..*e, self.find.replace.chars());
                                        }
                                        doc.text = chars.into_iter().collect();
                                        doc.dirty = true;
                                        self.find.status =
                                            format!("Substituídas {} ocorrências.", matches.len());
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                } else {
                    ui.label(
                        "Nenhum arquivo aberto. Use a árvore à esquerda para abrir um arquivo.",
                    );
                }
            });
        });

        self.show_completion_window(ui.ctx());
        self.show_diagnostics_window(ui.ctx());
        self.show_project_search_window(ui.ctx());
        self.show_debug_window(ui.ctx());
        self.show_program_modal(ui.ctx());
        self.show_build_config_modal(ui.ctx());
        self.show_file_dialog_modal(ui.ctx());
        self.show_pending_action_modal(ui.ctx());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_key_maps_common_sequences() {
        use egui::{Key, Modifiers};
        assert_eq!(
            RustIdeApp::terminal_key(Key::Enter, Modifiers::NONE),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            RustIdeApp::terminal_key(Key::ArrowUp, Modifiers::NONE),
            Some(b"\x1b[A".to_vec())
        );
        assert_eq!(
            RustIdeApp::terminal_key(Key::Tab, Modifiers::SHIFT),
            Some(b"\x1b[Z".to_vec())
        );
        assert_eq!(
            RustIdeApp::terminal_key(Key::C, Modifiers::CTRL),
            Some(vec![0x03])
        );
        assert_eq!(
            RustIdeApp::terminal_key(Key::F5, Modifiers::NONE),
            Some(b"\x1b[15~".to_vec())
        );
        assert_eq!(RustIdeApp::terminal_key(Key::Plus, Modifiers::CTRL), None);
    }

    #[test]
    fn limits_output_growth() {
        let mut app = RustIdeApp::new_empty();

        for _ in 0..(MAX_OUTPUT_BYTES / 1024 + 10) {
            app.push_output(OutputKind::Stdout, &"x".repeat(1024));
        }

        assert!(app.output_bytes <= MAX_OUTPUT_BYTES);
        assert!(app.output.len() <= MAX_OUTPUT_CHUNKS);
    }

    #[test]
    fn command_history_dedupes_and_caps() {
        let mut app = RustIdeApp::new_empty();
        app.record_command("a");
        app.record_command("b");
        app.record_command("a");
        assert_eq!(app.command_history, vec!["a".to_string(), "b".to_string()]);

        for i in 0..(MAX_HISTORY + 10) {
            app.record_command(&format!("cmd{i}"));
        }
        assert_eq!(app.command_history.len(), MAX_HISTORY);
        let expected = format!("cmd{}", MAX_HISTORY + 9);
        assert_eq!(
            app.command_history.first().map(String::as_str),
            Some(expected.as_str())
        );
        assert!(!app.command_history.iter().any(|item| item == "a"));
    }

    #[test]
    fn decode_text_rejects_binary_and_invalid_utf8() {
        assert_eq!(
            RustIdeApp::decode_text(b"texto ok".to_vec()),
            Ok("texto ok".to_string())
        );
        assert_eq!(
            RustIdeApp::decode_text(vec![0x61, 0x00, 0x62]),
            Err("o arquivo parece ser binário")
        );
        assert_eq!(
            RustIdeApp::decode_text(vec![0xFF, 0xFE, 0x41, 0x00]),
            Err("codificação UTF-16 não suportada")
        );
        assert_eq!(
            RustIdeApp::decode_text(vec![0xE9]),
            Err("o conteúdo não está em UTF-8")
        );
    }

    #[test]
    fn open_binary_file_warns_and_does_not_open() {
        let dir = std::env::temp_dir().join(format!(
            "rustide-bin-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dados.bin");
        std::fs::write(&path, [0x00, 0x01, 0x02, 0x03]).unwrap();

        let mut app = RustIdeApp::new_empty();
        app.open_file_now(path);

        assert!(app.editor.documents.is_empty());
        assert!(
            app.output
                .iter()
                .any(|chunk| chunk.text.contains("binário"))
        );
        assert!(
            app.output
                .iter()
                .any(|chunk| chunk.text.contains("apenas arquivos UTF-8"))
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn word_prefix_start_walks_back_identifier() {
        let chars: Vec<char> = "foo bar_baz".chars().collect();
        assert_eq!(RustIdeApp::word_prefix_start(&chars, 3), 0);
        assert_eq!(RustIdeApp::word_prefix_start(&chars, 7), 4);
        assert_eq!(RustIdeApp::word_prefix_start(&chars, 11), 4);
        assert_eq!(RustIdeApp::word_prefix_start(&chars, 0), 0);
        assert_eq!(RustIdeApp::word_prefix_start(&chars, 999), 4);
    }

    #[test]
    fn quotes_shell_arguments() {
        assert_eq!(RustIdeApp::shell_quote("/tmp/a.cpp"), "/tmp/a.cpp");
        assert_eq!(RustIdeApp::shell_quote("/tmp/a b.cpp"), "'/tmp/a b.cpp'");
        assert_eq!(RustIdeApp::shell_quote("a'b"), "'a'\\''b'");
        assert_eq!(RustIdeApp::shell_quote(""), "''");
    }

    #[test]
    fn detects_project_build_systems() {
        let base = std::env::temp_dir().join(format!(
            "rustide-build-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();

        let cmake = base.join("cmake");
        std::fs::create_dir_all(&cmake).unwrap();
        std::fs::write(cmake.join("CMakeLists.txt"), "").unwrap();
        assert_eq!(
            RustIdeApp::project_build_command(&cmake).as_deref(),
            Some("cmake -S . -B build -DCMAKE_EXPORT_COMPILE_COMMANDS=ON && cmake --build build")
        );

        let cmake_built = base.join("cmake_built");
        std::fs::create_dir_all(cmake_built.join("build")).unwrap();
        std::fs::write(cmake_built.join("CMakeLists.txt"), "").unwrap();
        std::fs::write(cmake_built.join("build").join("CMakeCache.txt"), "").unwrap();
        assert_eq!(
            RustIdeApp::project_build_command(&cmake_built).as_deref(),
            Some("cmake --build build")
        );

        let cargo = base.join("cargo");
        std::fs::create_dir_all(&cargo).unwrap();
        std::fs::write(cargo.join("Cargo.toml"), "").unwrap();
        assert_eq!(
            RustIdeApp::project_build_command(&cargo).as_deref(),
            Some("cargo build")
        );

        let meson = base.join("meson");
        std::fs::create_dir_all(meson.join("build")).unwrap();
        std::fs::write(meson.join("meson.build"), "").unwrap();
        std::fs::write(meson.join("build").join("build.ninja"), "").unwrap();
        assert_eq!(
            RustIdeApp::project_build_command(&meson).as_deref(),
            Some("meson compile -C build")
        );

        let make = base.join("make");
        std::fs::create_dir_all(&make).unwrap();
        std::fs::write(make.join("Makefile"), "").unwrap();
        assert_eq!(
            RustIdeApp::project_build_command(&make).as_deref(),
            Some("make")
        );

        let ninja = base.join("ninja");
        std::fs::create_dir_all(&ninja).unwrap();
        std::fs::write(ninja.join("build.ninja"), "").unwrap();
        assert_eq!(
            RustIdeApp::project_build_command(&ninja).as_deref(),
            Some("ninja")
        );

        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(RustIdeApp::project_build_command(&empty), None);

        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn builds_single_file_command() {
        let path = PathBuf::from("/tmp/projeto/main.cpp");
        let (command, output) =
            RustIdeApp::single_file_build_command(&path, Some(Path::new("/tmp/projeto"))).unwrap();
        assert!(command.starts_with("mkdir -p build && c++ -std=c++17"));
        assert!(command.contains("/tmp/projeto/main.cpp"));
        assert_eq!(output, PathBuf::from("/tmp/projeto/build/main"));

        let (command, _) =
            RustIdeApp::single_file_build_command(Path::new("/tmp/x/main.c"), None).unwrap();
        assert!(command.contains("cc -std=c17"));

        let (command, _) =
            RustIdeApp::single_file_build_command(Path::new("/tmp/x/main.rs"), None).unwrap();
        assert!(command.contains("rustc"));

        assert!(RustIdeApp::single_file_build_command(Path::new("/tmp/x/main.h"), None).is_none());
    }

    #[test]
    fn filters_build_configs_by_folder() {
        let mut app = RustIdeApp::new_empty();
        app.workspace_dir = Some(PathBuf::from("/proj/a"));
        app.build_configs = vec![
            BuildConfig {
                name: "A".to_string(),
                command: "make".to_string(),
                folder: Some(PathBuf::from("/proj/a")),
            },
            BuildConfig {
                name: "B".to_string(),
                command: "make".to_string(),
                folder: Some(PathBuf::from("/proj/b")),
            },
            BuildConfig {
                name: "G".to_string(),
                command: "make".to_string(),
                folder: None,
            },
        ];

        let names: Vec<String> = app
            .visible_build_configs()
            .into_iter()
            .map(|config| config.name)
            .collect();
        assert_eq!(names, vec!["A".to_string(), "G".to_string()]);
    }

    #[test]
    fn applies_theme_and_font_size() {
        let mut app = RustIdeApp::new_empty();
        app.preferences = Preferences {
            theme: ThemeChoice::Light,
            font_size: 20,
        };
        app.apply_prefs = true;

        let ctx = egui::Context::default();
        app.apply_preferences(&ctx);

        assert!(!app.apply_prefs);
        let style = ctx.global_style();
        assert_eq!(
            style
                .text_styles
                .get(&egui::TextStyle::Monospace)
                .map(|font| font.size),
            Some(20.0)
        );
    }

    #[test]
    fn cursor_line_col_counts_chars() {
        let text = "abc\ndef\n";
        assert_eq!(RustIdeApp::cursor_line_col(text, 0), (1, 1));
        assert_eq!(RustIdeApp::cursor_line_col(text, 3), (1, 4));
        assert_eq!(RustIdeApp::cursor_line_col(text, 4), (2, 1));
        assert_eq!(RustIdeApp::cursor_line_col(text, 8), (3, 1));
        // índices além do fim ficam na última posição
        assert_eq!(RustIdeApp::cursor_line_col(text, 999), (3, 1));
    }

    #[test]
    fn detects_line_endings() {
        assert_eq!(RustIdeApp::detect_line_ending(""), "LF");
        assert_eq!(RustIdeApp::detect_line_ending("a\nb\n"), "LF");
        assert_eq!(RustIdeApp::detect_line_ending("a\r\nb\r\n"), "CRLF");
        assert_eq!(RustIdeApp::detect_line_ending("a\rb"), "CR");
        assert_eq!(RustIdeApp::detect_line_ending("a\r\nb\nc"), "Misto");
    }
}
