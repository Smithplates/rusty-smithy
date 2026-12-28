use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

const DIAGNOSTIC_LIMIT: usize = 64 * 1024;

fn diagnostics(mut stream: impl Read) -> io::Result<String> {
    let mut bytes = Vec::new();
    let count = stream
        .by_ref()
        .take(DIAGNOSTIC_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    let truncated = count > DIAGNOSTIC_LIMIT;
    if truncated {
        let _ = bytes.pop();
        let _ = io::copy(&mut stream, &mut io::sink())?;
    }
    let mut text = String::from_utf8_lossy(&bytes).trim_end().to_owned();
    if truncated {
        text.push_str(" [stderr truncated]");
    }
    Ok(text)
}

fn wait(
    child: &mut Child,
    timeout: Duration,
) -> io::Result<(ExitStatus, thread::JoinHandle<io::Result<String>>)> {
    let start = Instant::now();
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| io::Error::other("missing stderr"))?;
    let reader = thread::Builder::new().spawn(move || diagnostics(stderr))?;
    loop {
        // Keep the process group ID reserved while a descendant holds stderr.
        if reader.is_finished()
            && let Some(status) = child.try_wait()?
        {
            return Ok((status, reader));
        }
        if start.elapsed() >= timeout {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "executable timed out",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn terminate(child: &mut Child) {
    #[cfg(unix)]
    {
        use rustix::process::{Pid, Signal, kill_process_group};
        let _ = kill_process_group(Pid::from_child(child), Signal::KILL);
    }
    drop(child.kill());
    drop(child.wait());
}

pub(super) fn run(
    mut command: Command,
    model: &str,
    staging: &Path,
    timeout: Duration,
) -> Result<String, String> {
    // An anonymous file keeps a provider that ignores stdin from blocking the deadline.
    let mut input = tempfile::tempfile_in(staging).map_err(|e| e.to_string())?;
    input
        .write_all(model.as_bytes())
        .map_err(|e| e.to_string())?;
    input.rewind().map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let _ = command.process_group(0);
    }
    let mut child = command
        .stdin(input)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("starting {}: {e}", command.get_program().display()))?;
    let (status, reader) = wait(&mut child, timeout).map_err(|e| {
        terminate(&mut child);
        e.to_string()
    })?;
    let text = reader
        .join()
        .map_err(|_| "reading stderr")?
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("{status}: {text}"));
    }
    Ok(text)
}

#[cfg(all(test, unix))]
mod tests {
    use super::run;
    use std::process::Command;
    use std::time::Duration;

    #[test]
    fn times_out_even_when_stdin_is_ignored() {
        let mut command = Command::new("/bin/sleep");
        let _ = command.arg("30");
        let staging = tempfile::tempdir().unwrap();
        let error = run(
            command,
            &"x".repeat(1_000_000),
            staging.path(),
            Duration::from_millis(100),
        )
        .unwrap_err();
        assert!(error.contains("timed out"), "{error}");
    }

    #[test]
    fn drains_verbose_stderr_without_retaining_it_all() {
        let mut command = Command::new("/bin/sh");
        let _ = command.args(["-c", "cat >&2"]);
        let staging = tempfile::tempdir().unwrap();
        let warning = run(
            command,
            &"x".repeat(1_000_000),
            staging.path(),
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(
            warning,
            format!("{} [stderr truncated]", "x".repeat(65_536))
        );
    }
}
