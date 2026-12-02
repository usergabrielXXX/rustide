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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("rustide-test-{name}-{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn read_dir_nodes_sorts_dirs_first_and_reports_missing_dir() {
        let dir = temp_dir("read");
        std::fs::write(dir.join("b.txt"), "b").unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        std::fs::create_dir(dir.join("zdir")).unwrap();
        std::fs::create_dir(dir.join("Adir")).unwrap();

        let (nodes, errors) = read_dir_nodes(&dir);
        assert!(errors.is_empty());
        let names: Vec<_> = nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["Adir", "zdir", "a.txt", "b.txt"]);
        assert!(nodes[0].is_dir);
        assert!(!nodes[2].is_dir);

        let missing = dir.join("missing");
        let (nodes, errors) = read_dir_nodes(&missing);
        assert!(nodes.is_empty());
        assert_eq!(errors.len(), 1);

        let _ = std::fs::remove_dir_all(dir);
    }
}
