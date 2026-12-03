use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::io::{AsRawFd, FromRawFd};
#[cfg(unix)]
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

const MAX_LINES: usize = 4000;

#[derive(Debug)]
enum TerminalEvent {
    Output(String),
    Closed,
}

/// Terminal interativo com PTY (Unix). O shell roda com stdin/stdout/stderr
/// ligados ao lado escravo do pseudo-terminal.
pub struct Terminal {
    master: std::fs::File,
    child: Option<Child>,
    events: Receiver<TerminalEvent>,
    screen: TerminalScreen,
    cols: u16,
    rows: u16,
    running: bool,
    shell: String,
    cwd: PathBuf,
}

impl Terminal {
    pub fn spawn(cwd: PathBuf, cols: u16, rows: u16) -> Result<Self, String> {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_string());
        let cols = cols.max(20);
        let rows = rows.max(5);

        let mut master_fd: libc::c_int = -1;
        let mut slave_fd: libc::c_int = -1;
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let result = unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                std::ptr::null_mut(),
                std::ptr::null(),
                &size,
            )
        };
        if result != 0 {
            return Err(format!(
                "não foi possível abrir o pseudo-terminal: {}",
                io::Error::last_os_error()
            ));
        }

        let stdin = unsafe { Stdio::from_raw_fd(libc::dup(slave_fd)) };
        let stdout = unsafe { Stdio::from_raw_fd(libc::dup(slave_fd)) };
        let stderr = unsafe { Stdio::from_raw_fd(libc::dup(slave_fd)) };
        let mut command = Command::new(&shell);
        command
            .current_dir(&cwd)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .stdin(stdin)
            .stdout(stdout)
            .stderr(stderr);

        // Cria uma sessão própria e define o PTY como terminal controlador.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                if libc::ioctl(0, libc::TIOCSCTTY, 0) == -1 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let child = match command.spawn() {
            Ok(child) => child,
            Err(err) => {
                unsafe {
                    libc::close(master_fd);
                    libc::close(slave_fd);
                }
                return Err(format!("não foi possível iniciar o shell: {err}"));
            }
        };
        unsafe {
            libc::close(slave_fd);
        }

        let master = unsafe { std::fs::File::from_raw_fd(master_fd) };
        let reader_fd = unsafe { libc::dup(master_fd) };
        if reader_fd < 0 {
            return Err(format!(
                "não foi possível duplicar o PTY: {}",
                io::Error::last_os_error()
            ));
        }
        let reader = unsafe { std::fs::File::from_raw_fd(reader_fd) };
        let (sender, events) = mpsc::channel();
        thread::spawn(move || reader_loop(reader, sender));

        Ok(Self {
            master,
            child: Some(child),
            events,
            screen: TerminalScreen::new(),
            cols,
            rows,
            running: true,
            shell,
            cwd,
        })
    }

    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        loop {
            match self.events.try_recv() {
                Ok(TerminalEvent::Output(text)) => {
                    self.screen.feed(&text);
                    changed = true;
                }
                Ok(TerminalEvent::Closed) => {
                    self.running = false;
                    self.screen.feed("\n[terminal encerrado]\n");
                    changed = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.running = false;
                    break;
                }
            }
        }
        changed
    }

    pub fn write_input(&mut self, bytes: &[u8]) -> Result<(), String> {
        if !self.running {
            return Err("terminal encerrado".to_string());
        }
        self.master
            .write_all(bytes)
            .and_then(|_| self.master.flush())
            .map_err(|err| format!("falha ao escrever no terminal: {err}"))
    }

    pub fn resize(&mut self, cols: u16, rows: u16) {
        let cols = cols.max(20);
        let rows = rows.max(5);
        if cols == self.cols && rows == self.rows {
            return;
        }
        self.cols = cols;
        self.rows = rows;
        let size = libc::winsize {
            ws_row: rows,
            ws_col: cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        unsafe {
            libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ, &size);
        }
    }

    pub fn clear(&mut self) {
        self.screen.clear();
    }

    /// Texto para exibição no painel, limitado às últimas `max_lines` linhas.
    /// O cursor do terminal é marcado com `▏` quando está no fim da linha.
    pub fn display_text(&self, max_lines: usize) -> String {
        self.screen.display_text(max_lines)
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn shell(&self) -> &str {
        &self.shell
    }

    pub fn cwd(&self) -> &std::path::Path {
        &self.cwd
    }

    #[cfg(test)]
    fn text(&self) -> String {
        self.screen
            .lines
            .iter()
            .map(|line| line.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGHUP);
            }
            let _ = child.kill();
            thread::spawn(move || {
                let _ = child.wait();
            });
        }
        self.running = false;
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.stop();
    }
}

fn reader_loop(mut reader: std::fs::File, sender: mpsc::Sender<TerminalEvent>) {
    let mut buffer = [0u8; 4096];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => {
                let text = String::from_utf8_lossy(&buffer[..count]).into_owned();
                if sender.send(TerminalEvent::Output(text)).is_err() {
                    return;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let _ = sender.send(TerminalEvent::Closed);
}

#[derive(Default)]
enum ParserState {
    #[default]
    Ground,
    Escape,
    Csi(String),
    Osc,
    OscEscape,
}

struct TerminalScreen {
    lines: Vec<Vec<char>>,
    row: usize,
    col: usize,
    state: ParserState,
}

impl TerminalScreen {
    fn new() -> Self {
        Self {
            lines: vec![Vec::new()],
            row: 0,
            col: 0,
            state: ParserState::Ground,
        }
    }

    fn feed(&mut self, input: &str) {
        for ch in input.chars() {
            let state = std::mem::take(&mut self.state);
            match state {
                ParserState::Ground => self.feed_ground(ch),
                ParserState::Escape => {
                    self.state = match ch {
                        '[' => ParserState::Csi(String::new()),
                        ']' => ParserState::Osc,
                        _ => ParserState::Ground,
                    };
                }
                ParserState::Csi(mut buffer) => {
                    if ch.is_ascii_alphabetic() || matches!(ch, '@' | '`' | '~') {
                        self.apply_csi(&buffer, ch);
                        self.state = ParserState::Ground;
                    } else if ch.is_ascii() && buffer.len() < 64 {
                        buffer.push(ch);
                        self.state = ParserState::Csi(buffer);
                    } else {
                        self.state = ParserState::Ground;
                    }
                }
                ParserState::Osc => {
                    self.state = match ch {
                        '\u{7}' => ParserState::Ground,
                        '\u{1b}' => ParserState::OscEscape,
                        _ => ParserState::Osc,
                    };
                }
                ParserState::OscEscape => {
                    self.state = if ch == '\\' {
                        ParserState::Ground
                    } else {
                        ParserState::Osc
                    };
                }
            }
        }
    }

    fn feed_ground(&mut self, ch: char) {
        match ch {
            '\u{1b}' => self.state = ParserState::Escape,
            '\r' => self.col = 0,
            '\n' => self.newline(),
            '\u{8}' => self.col = self.col.saturating_sub(1),
            '\t' => {
                let next = ((self.col / 8) + 1) * 8;
                while self.col < next {
                    self.put_char(' ');
                }
            }
            ch if ch.is_control() => {}
            ch => self.put_char(ch),
        }
    }

    fn put_char(&mut self, ch: char) {
        self.ensure_row();
        let line = &mut self.lines[self.row];
        while line.len() < self.col {
            line.push(' ');
        }
        if self.col < line.len() {
            line[self.col] = ch;
        } else {
            line.push(ch);
        }
        self.col += 1;
    }

    fn newline(&mut self) {
        self.row += 1;
        self.col = 0;
        self.ensure_row();
        self.trim_scrollback();
    }

    fn ensure_row(&mut self) {
        while self.row >= self.lines.len() {
            self.lines.push(Vec::new());
        }
    }

    fn trim_scrollback(&mut self) {
        while self.lines.len() > MAX_LINES && self.row > 0 {
            self.lines.remove(0);
            self.row -= 1;
        }
    }

    fn clear(&mut self) {
        self.lines.clear();
        self.lines.push(Vec::new());
        self.row = 0;
        self.col = 0;
    }

    fn display_text(&self, max_lines: usize) -> String {
        let start = self.lines.len().saturating_sub(max_lines).min(self.row);
        let mut text = String::new();
        for (index, line) in self.lines.iter().enumerate().skip(start) {
            let content = line.iter().collect::<String>();
            text.push_str(&content);
            if index == self.row && self.col >= line.len() {
                text.push('▏');
            }
            text.push('\n');
        }
        text
    }

    fn apply_csi(&mut self, params: &str, final_char: char) {
        let values: Vec<usize> = params
            .trim_start_matches('?')
            .split(';')
            .filter_map(|part| {
                if part.is_empty() {
                    None
                } else {
                    part.parse::<usize>().ok()
                }
            })
            .collect();
        let first = |default: usize| values.first().copied().unwrap_or(default).max(1);

        match final_char {
            'A' => self.row = self.row.saturating_sub(first(1)),
            'B' => {
                self.row += first(1);
                self.ensure_row();
                self.trim_scrollback();
            }
            'C' => self.col += first(1),
            'D' => self.col = self.col.saturating_sub(first(1)),
            'E' => {
                self.row += first(1);
                self.col = 0;
                self.ensure_row();
                self.trim_scrollback();
            }
            'F' => {
                self.row = self.row.saturating_sub(first(1));
                self.col = 0;
            }
            'G' | '`' => self.col = first(1) - 1,
            'd' => {
                self.row = first(1) - 1;
                self.ensure_row();
            }
            'H' | 'f' => {
                self.row = values.first().copied().unwrap_or(1).max(1) - 1;
                self.col = values.get(1).copied().unwrap_or(1).max(1) - 1;
                self.ensure_row();
                self.trim_scrollback();
            }
            'K' => {
                let mode = values.first().copied().unwrap_or(0);
                self.ensure_row();
                let line = &mut self.lines[self.row];
                match mode {
                    1 => {
                        for cell in line.iter_mut().take(self.col + 1) {
                            *cell = ' ';
                        }
                    }
                    2 => line.clear(),
                    _ => line.truncate(self.col),
                }
            }
            'J' => {
                let mode = values.first().copied().unwrap_or(0);
                match mode {
                    2 | 3 => self.clear(),
                    0 => {
                        self.ensure_row();
                        self.lines[self.row].truncate(self.col);
                        self.lines.truncate(self.row + 1);
                    }
                    1 => {
                        for index in 0..self.row {
                            self.lines[index].clear();
                        }
                        self.ensure_row();
                        for cell in self.lines[self.row].iter_mut().take(self.col + 1) {
                            *cell = ' ';
                        }
                    }
                    _ => {}
                }
            }
            'X' => {
                let count = first(1);
                self.ensure_row();
                let line = &mut self.lines[self.row];
                for index in self.col..(self.col + count).min(line.len()) {
                    line[index] = ' ';
                }
            }
            'P' => {
                let count = first(1);
                self.ensure_row();
                let line = &mut self.lines[self.row];
                let end = (self.col + count).min(line.len());
                if self.col < end {
                    line.drain(self.col..end);
                }
            }
            '@' => {
                let count = first(1);
                self.ensure_row();
                let line = &mut self.lines[self.row];
                let at = self.col.min(line.len());
                for _ in 0..count {
                    line.insert(at, ' ');
                }
            }
            'm' | 'h' | 'l' | 'r' | 's' | 'u' => {}
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn renders_text_and_newlines() {
        let mut screen = TerminalScreen::new();
        screen.feed("hello\nworld");
        assert_eq!(screen.lines[0], "hello".chars().collect::<Vec<_>>());
        assert_eq!(screen.lines[1], "world".chars().collect::<Vec<_>>());
        assert_eq!((screen.row, screen.col), (1, 5));
    }

    #[test]
    fn handles_carriage_return_and_backspace() {
        let mut screen = TerminalScreen::new();
        screen.feed("abc\rX");
        assert_eq!(screen.lines[0], "Xbc".chars().collect::<Vec<_>>());
        screen.feed("\u{8}\u{8}Z");
        assert_eq!(screen.lines[0], "Zbc".chars().collect::<Vec<_>>());
    }

    #[test]
    fn strips_ansi_colors_and_cursor_sequences() {
        let mut screen = TerminalScreen::new();
        screen.feed("\u{1b}[31mred\u{1b}[0m normal");
        assert_eq!(
            screen.lines[0].iter().collect::<String>(),
            "red normal".to_string()
        );

        screen.feed("\r\u{1b}[Knovo");
        assert_eq!(screen.lines[0].iter().collect::<String>(), "novo");
    }

    #[test]
    fn moves_cursor_and_clears_screen() {
        let mut screen = TerminalScreen::new();
        screen.feed("abc\nxyz");
        screen.feed("\u{1b}[2D!");
        assert_eq!(screen.lines[1].iter().collect::<String>(), "x!z");
        screen.feed("\u{1b}[2J");
        assert_eq!(screen.lines.len(), 1);
        assert!(screen.lines[0].is_empty());
        assert_eq!((screen.row, screen.col), (0, 0));
    }

    #[test]
    fn handles_incomplete_escape_sequences_across_chunks() {
        let mut screen = TerminalScreen::new();
        screen.feed("a\u{1b}[3");
        screen.feed("1mb");
        assert_eq!(screen.lines[0].iter().collect::<String>(), "ab");
    }

    #[test]
    fn display_text_marks_cursor_and_limits_scrollback() {
        let mut screen = TerminalScreen::new();
        screen.feed("um\ndois");
        assert_eq!(screen.display_text(10), "um\ndois▏\n");
        screen.feed("\n");
        assert_eq!(screen.display_text(2), "dois\n▏\n");
    }

    #[test]
    #[ignore = "requer SHELL interativo no PATH"]
    fn pty_runs_commands_and_shows_output() {
        let dir = std::env::temp_dir();
        let mut terminal = Terminal::spawn(dir, 100, 30).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut sent = false;
        let mut saw_output = false;

        while Instant::now() < deadline && !saw_output {
            if !sent {
                terminal.write_input(b"echo RUSTIDE_TERMINAL_OK\r").unwrap();
                sent = true;
            }
            terminal.poll();
            if terminal.text().contains("RUSTIDE_TERMINAL_OK") {
                saw_output = true;
            }
            thread::sleep(Duration::from_millis(50));
        }

        assert!(saw_output, "o terminal não exibiu a saída do comando");
        terminal.stop();
    }
}
