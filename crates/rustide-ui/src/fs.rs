use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct FileNode {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub expanded: bool,
    pub loaded: bool,
    pub children: Vec<FileNode>,
}

pub fn read_dir_nodes(path: &Path) -> (Vec<FileNode>, Vec<String>) {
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
