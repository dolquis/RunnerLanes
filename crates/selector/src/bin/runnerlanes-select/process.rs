//! Run a tool with an empty environment, a time limit and a bounded output.

use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub struct Finished {
    /// `None` if a signal ended the tool.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// The output was longer than the limit and is incomplete.
    pub overflow: bool,
}

const STDERR_LIMIT: u64 = 4096;

/// Returns `Ok(None)` if the tool did not end in time. It is killed then.
pub fn run(
    command: &mut Command,
    input: &[u8],
    output_limit: usize,
    time_limit: Duration,
) -> io::Result<Option<Finished>> {
    let started = Instant::now();
    let mut child = command
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pipes = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (Some(mut stdin), Some(stdout), Some(stderr)) = pipes else {
        return Err(io::Error::other("a pipe is missing"));
    };
    thread::scope(|scope| {
        // A tool that fails early closes its input. Its exit code tells why.
        scope.spawn(move || drop(stdin.write_all(input)));
        let errors = scope.spawn(move || read(stderr, STDERR_LIMIT));
        let (send, received) = mpsc::channel();
        scope.spawn(move || send.send(read(stdout, output_limit as u64 + 1)));

        let output = received.recv_timeout(time_limit);
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break Some(status);
            }
            if output.is_err() || started.elapsed() >= time_limit {
                child.kill()?;
                child.wait()?;
                break None;
            }
            thread::sleep(Duration::from_millis(1));
        };
        let (Some(status), Ok(output)) = (status, output) else {
            return Ok(None);
        };
        let mut stdout = output?;
        let overflow = stdout.len() > output_limit;
        stdout.truncate(output_limit);
        let stderr = errors
            .join()
            .map_err(|_| io::Error::other("a reader failed"))??;
        Ok(Some(Finished {
            code: status.code(),
            stdout,
            stderr,
            overflow,
        }))
    })
}

fn read(source: impl Read, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    source.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}
