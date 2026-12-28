//! A registration owns one serial JVM, including discovery.

use std::ffi::OsStr;
use std::io::{self, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use super::{JavaLogging, NATIVE_PLUGINS};

pub(super) struct Session {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    _source: Option<tempfile::TempDir>,
    failed: bool,
}

impl Session {
    pub(super) fn start(
        classpath: &OsStr,
        classes: Option<&Path>,
        logging: JavaLogging,
    ) -> Result<(Self, Vec<u8>), String> {
        let mut command = Command::new("java");
        let _ = command
            .arg(format!(
                "-Drusty.smithy.nativePlugins={}",
                NATIVE_PLUGINS.join(",")
            ))
            .arg("--class-path");
        let source = if let Some(classes) = classes {
            if !classes.join("SmithyBridge.class").is_file() {
                return Err(format!(
                    "missing SmithyBridge.class in {}",
                    classes.display()
                ));
            }
            let cp = std::env::join_paths(
                [classes.to_owned()]
                    .into_iter()
                    .chain(std::env::split_paths(classpath)),
            )
            .map_err(|e| e.to_string())?;
            let _ = command.arg(cp).arg("SmithyBridge");
            None
        } else {
            let dir = tempfile::tempdir().map_err(bridge_error)?;
            let path = dir.path().join("SmithyBridge.java");
            std::fs::write(&path, include_str!("SmithyBridge.java")).map_err(bridge_error)?;
            let _ = command.arg(classpath).arg(path);
            Some(dir)
        };
        match logging {
            JavaLogging::JvmDefault => {}
            JavaLogging::SmithyDefault => {
                let _ = command.arg("default");
            }
            JavaLogging::Level(threshold) => {
                let _ = command.arg(threshold.to_string());
            }
        }
        // Diagnostics bypass the protocol and cannot fill an unread pipe.
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(bridge_error)?;
        let mut session = Self {
            input: child.stdin.take().ok_or("missing Java stdin")?,
            output: BufReader::new(child.stdout.take().ok_or("missing Java stdout")?),
            child,
            _source: source,
            failed: false,
        };
        let providers = session.discover(Duration::from_secs(60))?;
        Ok((session, providers))
    }

    // Older bridge classes read stdin until EOF instead of initiating discovery.
    fn discover(&mut self, timeout: Duration) -> Result<Vec<u8>, String> {
        let (sender, receiver) = mpsc::channel();
        let output = &mut self.output;
        std::thread::scope(|scope| {
            let _reader = scope.spawn(move || drop(sender.send(reply(output))));
            let Ok(result) = receiver.recv_timeout(timeout) else {
                drop(self.child.kill());
                return Err(
                    "Java discovery timed out; check the JDK and recompile bridge classes".into(),
                );
            };
            result.map_err(bridge_error)?
        })
    }

    pub(super) fn invoke(&mut self, request: &[u8]) -> Result<Vec<u8>, String> {
        if self.failed {
            return Err("Java plugin bridge disconnected".into());
        }
        let size = i32::try_from(request.len()).map_err(|_| "Java request exceeds 2 GiB")?;
        // A partial frame poisons the session. Never replay a side-effecting request.
        self.failed = true;
        self.input
            .write_all(&size.to_be_bytes())
            .map_err(bridge_error)?;
        self.input.write_all(request).map_err(bridge_error)?;
        let result = reply(&mut self.output).map_err(bridge_error)?;
        self.failed = false;
        result
    }
}

fn bridge_error(error: impl std::fmt::Display) -> String {
    format!("Java plugin bridge: {error}")
}

// Positive sizes frame JSON, negative sizes frame provider failures.
fn reply(input: &mut impl Read) -> io::Result<Result<Vec<u8>, String>> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    // JVM diagnostics can bypass System.setOut. Never parse them as a size.
    if &header != b"RSB2" {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid Java bridge frame; check bridge version and JVM stdout logging",
        ));
    }
    input.read_exact(&mut header)?;
    let size = i32::from_be_bytes(header);
    if matches!(size, 0 | i32::MIN) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid frame size",
        ));
    }
    let length = u64::from(size.unsigned_abs());
    let mut data = Vec::new();
    if input.take(length).read_to_end(&mut data)? as u64 != length {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "truncated Java reply",
        ));
    }
    Ok(if size > 0 {
        Ok(data)
    } else {
        Err(String::from_utf8_lossy(&data).into_owned())
    })
}

impl Drop for Session {
    fn drop(&mut self) {
        // A provider may have started non-daemon threads.
        drop(self.child.kill());
        drop(self.child.wait());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_failure_does_not_consume_the_next_response() {
        let mut bytes = &b"RSB2\xff\xff\xff\xfdBADRSB2\0\0\0\x02{}"[..];
        assert_eq!(reply(&mut bytes).unwrap().unwrap_err(), "BAD");
        assert_eq!(reply(&mut bytes).unwrap().unwrap(), b"{}");
        assert_eq!(bytes, b"");
    }

    #[test]
    fn rejects_truncated_frame() {
        let mut bytes = &b"RSB2\0\0\0\x05abc"[..];
        assert_eq!(
            reply(&mut bytes).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn rejects_jvm_logging_before_reading_a_length() {
        let mut bytes = &b"[0.5s][info][gc] pause"[..];
        assert_eq!(
            reply(&mut bytes).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }

    #[cfg(unix)]
    #[test]
    fn terminates_a_legacy_child_waiting_for_eof() {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut session = Session {
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            _source: None,
            failed: false,
        };
        let error = session.discover(Duration::from_millis(100)).unwrap_err();
        assert!(error.contains("timed out"));
        assert!(!session.child.wait().unwrap().success());
    }
}
