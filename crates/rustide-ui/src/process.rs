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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputKind {
    Command,
    Stdout,
    Stderr,
    Info,
    Error,
}

#[derive(Debug)]
pub struct ProcessExit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub stopped: bool,
}

#[derive(Debug)]
pub enum ProcessEvent {
    Output(OutputKind, String),
    Finished(ProcessExit),
    Failed(String),
}

pub struct RunningProcess {
    events: Receiver<ProcessEvent>,
    pid: Arc<AtomicU32>,
    stopping: Arc<AtomicBool>,
}

impl RunningProcess {
    pub fn spawn(command: String, cwd: PathBuf) -> Self {
        Self::spawn_with_env(command, cwd, Vec::new())
    }

    pub fn spawn_with_env(command: String, cwd: PathBuf, envs: Vec<(String, String)>) -> Self {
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
                .envs(envs)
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

    pub fn stop(&self) {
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

    pub fn is_stopping(&self) -> bool {
        self.stopping.load(Ordering::SeqCst)
    }

    pub fn try_recv(&self) -> Result<ProcessEvent, TryRecvError> {
        self.events.try_recv()
    }

    #[cfg(test)]
    pub fn pid(&self) -> &Arc<AtomicU32> {
        &self.pid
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn collect_until_finished(events: &RunningProcess, timeout: Duration) -> (String, ProcessExit) {
        let deadline = Instant::now() + timeout;
        let mut output = String::new();

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match events.try_recv() {
                Ok(ProcessEvent::Output(_, text)) => output.push_str(&text),
                Ok(ProcessEvent::Finished(exit)) => return (output, exit),
                Ok(ProcessEvent::Failed(message)) => panic!("falha inesperada: {message}"),
                Err(TryRecvError::Empty) => {
                    if remaining.is_zero() {
                        panic!("tempo esgotado ao esperar o processo")
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(TryRecvError::Disconnected) => {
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

        let (output, exit) = collect_until_finished(&process, Duration::from_secs(10));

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

        let first = {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match process.try_recv() {
                    Ok(ev) => break ev,
                    Err(TryRecvError::Empty) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(10))
                    }
                    other => panic!("primeiro evento não chegou: {other:?}"),
                }
            }
        };
        assert!(
            matches!(first, ProcessEvent::Output(_, ref text) if text.contains("inicio")),
            "esperava saída inicial, veio {first:?}"
        );

        let (rest, exit) = collect_until_finished(&process, Duration::from_secs(10));
        assert!(rest.contains("fim"));
        assert_eq!(exit.code, Some(0));
        assert!(!exit.stopped);
    }

    #[test]
    fn stop_terminates_process_group() {
        let process = RunningProcess::spawn("sleep 30".to_string(), std::env::temp_dir());

        let deadline = Instant::now() + Duration::from_secs(5);
        while process.pid().load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        assert_ne!(
            process.pid().load(Ordering::SeqCst),
            0,
            "PID não foi registrado"
        );

        process.stop();
        let (_, exit) = collect_until_finished(&process, Duration::from_secs(10));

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
            match process.try_recv() {
                Ok(ProcessEvent::Output(OutputKind::Stdout, text)) => stdout.push_str(&text),
                Ok(ProcessEvent::Output(OutputKind::Stderr, text)) => stderr.push_str(&text),
                Ok(ProcessEvent::Output(_, _)) => unreachable!(),
                Ok(ProcessEvent::Finished(_)) => break,
                Ok(ProcessEvent::Failed(message)) => panic!("falha inesperada: {message}"),
                Err(TryRecvError::Empty) if !remaining.is_zero() => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(TryRecvError::Empty) => panic!("tempo esgotado"),
                Err(TryRecvError::Disconnected) => panic!("canal desconectado"),
            }
        }

        assert_eq!(stdout, "saida\n");
        assert_eq!(stderr, "erro\n");
    }
}
