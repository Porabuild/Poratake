use std::fmt;
use std::io::{Read, Write};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread::Scope;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct ProcessOutput {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub enum ProcessError {
    Spawn(std::io::Error),
    Io(std::io::Error),
    TimedOut(Duration),
}

impl fmt::Display for ProcessError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(error) => write!(formatter, "failed to start the process: {error}"),
            Self::Io(error) => write!(formatter, "process I/O failed: {error}"),
            Self::TimedOut(timeout) => write!(
                formatter,
                "the process did not finish within {} seconds",
                timeout.as_secs()
            ),
        }
    }
}

impl std::error::Error for ProcessError {}

enum Stream {
    Stdout,
    Stderr,
}

type StreamMessage = (Stream, std::io::Result<Vec<u8>>);

pub fn run_with_input(
    command: &mut Command,
    input: &[u8],
    timeout: Duration,
) -> Result<ProcessOutput, ProcessError> {
    let deadline = Instant::now() + timeout;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(ProcessError::Spawn)?;
    let result = std::thread::scope(|scope| {
        let collected = collect(scope, &mut child, input, deadline, timeout);
        if collected.is_err() {
            terminate(&mut child);
        }
        collected
    });
    let (stdout, stderr) = result?;
    let status = child.wait().map_err(ProcessError::Io)?;
    Ok(ProcessOutput {
        status,
        stdout,
        stderr,
    })
}

fn collect<'scope>(
    scope: &'scope Scope<'scope, '_>,
    child: &mut Child,
    input: &'scope [u8],
    deadline: Instant,
    timeout: Duration,
) -> Result<(Vec<u8>, Vec<u8>), ProcessError> {
    let mut stdin = child.stdin.take().ok_or_else(|| missing_pipe("stdin"))?;
    let stdout = child.stdout.take().ok_or_else(|| missing_pipe("stdout"))?;
    let stderr = child.stderr.take().ok_or_else(|| missing_pipe("stderr"))?;
    spawn_scoped(scope, "process-stdin", move || {
        let _ = stdin.write_all(input);
    })?;
    let (sender, receiver) = channel();
    spawn_reader(
        scope,
        "process-stdout",
        stdout,
        Stream::Stdout,
        sender.clone(),
    )?;
    spawn_reader(scope, "process-stderr", stderr, Stream::Stderr, sender)?;
    receive_streams(&receiver, deadline, timeout)
}

fn spawn_reader<'scope>(
    scope: &'scope Scope<'scope, '_>,
    name: &str,
    mut stream: impl Read + Send + 'scope,
    kind: Stream,
    sender: Sender<StreamMessage>,
) -> Result<(), ProcessError> {
    spawn_scoped(scope, name, move || {
        let mut bytes = Vec::new();
        let result = stream.read_to_end(&mut bytes).map(|_| bytes);
        let _ = sender.send((kind, result));
    })
}

fn spawn_scoped<'scope>(
    scope: &'scope Scope<'scope, '_>,
    name: &str,
    work: impl FnOnce() + Send + 'scope,
) -> Result<(), ProcessError> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn_scoped(scope, work)
        .map(|_| ())
        .map_err(ProcessError::Io)
}

fn receive_streams(
    receiver: &Receiver<StreamMessage>,
    deadline: Instant,
    timeout: Duration,
) -> Result<(Vec<u8>, Vec<u8>), ProcessError> {
    let mut stdout = None;
    let mut stderr = None;
    while stdout.is_none() || stderr.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let (kind, bytes) = match receiver.recv_timeout(remaining) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => return Err(ProcessError::TimedOut(timeout)),
            Err(RecvTimeoutError::Disconnected) => return Err(missing_pipe("output")),
        };
        let bytes = bytes.map_err(ProcessError::Io)?;
        match kind {
            Stream::Stdout => stdout = Some(bytes),
            Stream::Stderr => stderr = Some(bytes),
        }
    }
    Ok((stdout.unwrap_or_default(), stderr.unwrap_or_default()))
}

fn terminate(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn missing_pipe(name: &str) -> ProcessError {
    ProcessError::Io(std::io::Error::other(format!(
        "the process {name} pipe was unavailable"
    )))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn feeds_stdin_and_collects_both_streams() {
        let output = run_with_input(
            &mut shell("cat; printf warning >&2; exit 3"),
            b"recognized",
            Duration::from_secs(5),
        )
        .expect("process output");

        assert_eq!(output.stdout, b"recognized");
        assert_eq!(output.stderr, b"warning");
        assert_eq!(output.status.code(), Some(3));
    }

    #[test]
    fn streams_input_larger_than_a_pipe_buffer() {
        let input = vec![b'x'; 1024 * 1024];
        let output = run_with_input(&mut shell("cat"), &input, Duration::from_secs(10))
            .expect("process output");

        assert_eq!(output.stdout.len(), input.len());
        assert!(output.status.success());
    }

    #[test]
    fn stops_a_process_that_exceeds_the_timeout() {
        let started = Instant::now();
        let error = run_with_input(&mut shell("exec sleep 5"), b"", Duration::from_millis(100))
            .expect_err("process should time out");

        assert!(matches!(error, ProcessError::TimedOut(_)));
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn tolerates_a_process_that_ignores_its_input() {
        let output = run_with_input(
            &mut shell("exit 0"),
            &vec![0; 1024 * 1024],
            Duration::from_secs(5),
        )
        .expect("process output");

        assert!(output.status.success());
    }

    #[test]
    fn reports_a_missing_executable() {
        let error = run_with_input(
            &mut Command::new("/nonexistent/poratake-tool"),
            b"",
            Duration::from_secs(1),
        )
        .expect_err("missing executable");

        assert!(matches!(error, ProcessError::Spawn(_)));
    }
}
