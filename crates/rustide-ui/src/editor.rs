use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct OpenDocument {
    pub path: PathBuf,
    pub text: String,
    pub dirty: bool,
    pub disk_modified: Option<SystemTime>,
}

#[derive(Default)]
pub struct EditorState {
    pub documents: Vec<OpenDocument>,
    pub active: Option<usize>,
}

impl EditorState {
    pub fn active_doc(&self) -> Option<&OpenDocument> {
        self.active.and_then(|i| self.documents.get(i))
    }

    pub fn active_path(&self) -> Option<&Path> {
        self.active_doc().map(|d| d.path.as_path())
    }

    pub fn any_dirty(&self) -> bool {
        self.documents.iter().any(|d| d.dirty)
    }

    pub fn title(&self) -> String {
        match self.active_doc() {
            Some(doc) => {
                let mut title = doc.path.display().to_string();
                if doc.dirty {
                    title.push_str(" [modificado]");
                }
                title
            }
            None => "Sem arquivo aberto".to_string(),
        }
    }

    pub fn clear(&mut self) {
        self.documents.clear();
        self.active = None;
    }

    pub fn open_or_activate(
        &mut self,
        path: PathBuf,
        text: String,
        disk_modified: Option<SystemTime>,
    ) -> usize {
        if let Some(idx) = self.documents.iter().position(|d| d.path == path) {
            self.active = Some(idx);
            return idx;
        }
        self.documents.push(OpenDocument {
            path,
            text,
            dirty: false,
            disk_modified,
        });
        let idx = self.documents.len() - 1;
        self.active = Some(idx);
        idx
    }

    pub fn close(&mut self, idx: usize) -> Option<OpenDocument> {
        if idx >= self.documents.len() {
            return None;
        }
        let doc = self.documents.remove(idx);
        match self.documents.len() {
            0 => self.active = None,
            _ if self.active == Some(idx) => {
                let new_idx = idx.min(self.documents.len() - 1);
                self.active = Some(new_idx);
            }
            _ if self.active.is_some_and(|a| a > idx) => {
                self.active = Some(self.active.unwrap() - 1);
            }
            _ => {}
        }
        Some(doc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_reflects_dirty_state() {
        let mut editor = EditorState::default();
        assert_eq!(editor.title(), "Sem arquivo aberto");

        editor.open_or_activate(PathBuf::from("/tmp/a.txt"), "hello".into(), None);
        if let Some(doc) = editor.active.and_then(|i| editor.documents.get_mut(i)) {
            doc.dirty = true;
        }
        assert_eq!(editor.title(), "/tmp/a.txt [modificado]");

        editor.clear();
        assert_eq!(editor.title(), "Sem arquivo aberto");
        assert!(!editor.any_dirty());
    }

    #[test]
    fn open_or_activate_reuses_existing_tab() {
        let mut editor = EditorState::default();
        let a = editor.open_or_activate(PathBuf::from("/tmp/a.txt"), "a".into(), None);
        let _b = editor.open_or_activate(PathBuf::from("/tmp/b.txt"), "b".into(), None);
        let a2 = editor.open_or_activate(PathBuf::from("/tmp/a.txt"), "ignored".into(), None);
        assert_eq!(a, 0);
        assert_eq!(a2, 0);
        assert_eq!(editor.documents.len(), 2);
        assert_eq!(editor.active, Some(0));
        assert_eq!(editor.documents[0].text, "a");
    }

    #[test]
    fn close_updates_active_index() {
        let mut editor = EditorState::default();
        editor.open_or_activate(PathBuf::from("/tmp/a.txt"), "a".into(), None);
        editor.open_or_activate(PathBuf::from("/tmp/b.txt"), "b".into(), None);
        editor.open_or_activate(PathBuf::from("/tmp/c.txt"), "c".into(), None);
        editor.active = Some(2);
        editor.close(2);
        assert_eq!(editor.active, Some(1));
        editor.active = Some(0);
        editor.close(0);
        assert_eq!(editor.active, Some(0));
        assert_eq!(editor.active_path(), Some(Path::new("/tmp/b.txt")));
    }
}
