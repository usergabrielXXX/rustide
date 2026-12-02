use std::path::PathBuf;

#[derive(Default)]
pub struct EditorState {
    pub selected_file: Option<PathBuf>,
    pub text: String,
    pub dirty: bool,
}

impl EditorState {
    pub fn title(&self) -> String {
        match &self.selected_file {
            Some(path) => {
                let mut title = path.display().to_string();
                if self.dirty {
                    title.push_str(" [modificado]");
                }
                title
            }
            None => "Sem arquivo aberto".to_string(),
        }
    }

    pub fn clear(&mut self) {
        self.selected_file = None;
        self.text.clear();
        self.dirty = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_reflects_dirty_state() {
        let mut editor = EditorState::default();
        assert_eq!(editor.title(), "Sem arquivo aberto");

        editor.selected_file = Some(PathBuf::from("/tmp/a.txt"));
        editor.dirty = true;
        assert_eq!(editor.title(), "/tmp/a.txt [modificado]");

        editor.clear();
        assert_eq!(editor.title(), "Sem arquivo aberto");
        assert!(!editor.dirty);
    }
}
