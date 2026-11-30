//! Child-process plumbing shared by the capture, encode and decode stages.
//!
//! Every stage drives one ffmpeg process with three pipes:
//!
//! * stdin carries raw frames (encoder) or the compressed stream (decoder);
//! * stdout carries the opposite direction, read by a stage-specific thread;
//! * stderr is drained continuously by [`ChildProcess`] itself, because a full
//!   stderr pipe would block ffmpeg forever. The last lines are kept so a
//!   failure can be classified into a useful ER code.
//!
//! The handle is kill-on-drop: a panic in the pipeline must not leave an
//! orphaned encoder consuming the user's battery.

use crate::error::{stage_error, Stage};
use er_core::error::{EasyRemoteError, Result};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Lines of stderr kept for diagnostics.
const STDERR_TAIL_LINES: usize = 96;

#[derive(Debug, Default)]
struct StderrTail {
    lines: VecDeque<String>,
}

impl StderrTail {
    fn push(&mut self, line: String) {
        if self.lines.len() == STDERR_TAIL_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    fn join(&self, max_chars: usize) -> String {
        let joined = self.lines.iter().cloned().collect::<Vec<_>>().join(
            "
",
        );
        if joined.chars().count() <= max_chars {
            return joined;
        }
        let tail: String = joined
            .chars()
            .rev()
            .take(max_chars)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("...{tail}")
    }
}

/// A spawned ffmpeg process with a drained stderr pipe.
/// stderr 逐行回调；解码器用它从 `showinfo` 里取每帧时间戳。
pub type StderrHook = Box<dyn FnMut(&str) + Send>;

pub(crate) struct ChildProcess {
    program: String,
    stage: Stage,
    child: Child,
    stderr_tail: Arc<Mutex<StderrTail>>,
    stderr_thread: Option<JoinHandle<()>>,
}

impl ChildProcess {
    /// Spawn a process with piped stdio and start the stderr drain thread.
    ///
    /// `hook` receives every stderr line before it is stored; the decoder uses
    /// it to pick up per-frame presentation timestamps from `showinfo`.
    pub fn spawn(mut command: Command, stage: Stage, hook: Option<StderrHook>) -> Result<Self> {
        let program = command.get_program().to_string_lossy().to_string();
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().map_err(|err| {
            let message = if err.kind() == std::io::ErrorKind::NotFound {
                format!("{program} is not installed or not on PATH")
            } else {
                format!("failed to start {program}")
            };
            crate::error::start_error(stage, message, &err.to_string())
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            EasyRemoteError::new(
                stage.unavailable_code(),
                format!("{program} did not expose a stderr pipe"),
            )
        })?;
        let tail = Arc::new(Mutex::new(StderrTail::default()));
        let thread_tail = Arc::clone(&tail);
        let thread_name = format!("ffmpeg-stderr-{}", stage.as_str());
        let stderr_thread = std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                let mut hook = hook;
                let reader = BufReader::new(stderr);
                for line in reader.lines() {
                    let Ok(line) = line else { break };
                    if let Some(callback) = hook.as_mut() {
                        callback(&line);
                    }
                    if let Ok(mut guard) = thread_tail.lock() {
                        guard.push(line);
                    }
                }
            })
            .map_err(|err| {
                EasyRemoteError::new(
                    stage.unavailable_code(),
                    format!("cannot start stderr reader: {err}"),
                )
            })?;
        Ok(Self {
            program,
            stage,
            child,
            stderr_tail: tail,
            stderr_thread: Some(stderr_thread),
        })
    }

    pub fn take_stdin(&mut self) -> Option<ChildStdin> {
        self.child.stdin.take()
    }

    pub fn take_stdout(&mut self) -> Option<ChildStdout> {
        self.child.stdout.take()
    }

    /// Last lines of stderr, bounded so error payloads stay small.
    pub fn stderr_text(&self) -> String {
        self.stderr_tail
            .lock()
            .map(|tail| tail.join(4_000))
            .unwrap_or_default()
    }

    /// Error for an I/O failure on one of the pipes.
    pub fn pipe_error(&self, action: &str) -> EasyRemoteError {
        stage_error(
            self.stage,
            format!("{} {action}", self.program),
            &self.stderr_text(),
        )
    }

    pub fn wait(&mut self) -> std::io::Result<ExitStatus> {
        self.child.wait()
    }

    /// Give the process a short grace period; fail fast when ffmpeg rejected
    /// its arguments on startup.
    pub fn ensure_running(&mut self, grace: Duration) -> Result<()> {
        let deadline = Instant::now() + grace;
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => {
                    return Err(crate::error::start_error(
                        self.stage,
                        format!(
                            "{} exited during start-up ({})",
                            self.program,
                            status
                                .code()
                                .map(|c| c.to_string())
                                .unwrap_or_else(|| "signal".into())
                        ),
                        &self.stderr_text(),
                    ));
                }
                Ok(None) => {}
                Err(err) => {
                    return Err(EasyRemoteError::new(
                        self.stage.unavailable_code(),
                        format!("cannot poll {}: {err}", self.program),
                    ));
                }
            }
            if Instant::now() >= deadline {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Stop the process and wait for it to be reaped.
    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for ChildProcess {
    fn drop(&mut self) {
        self.kill();
        if let Some(thread) = self.stderr_thread.take() {
            // The child is gone, so the pipe reaches EOF and the thread ends.
            let _ = thread.join();
        }
    }
}

impl std::fmt::Debug for ChildProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChildProcess")
            .field("program", &self.program)
            .field("stage", &self.stage)
            .field("pid", &self.child.id())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shell invocation with the platform's own interpreter.
    ///
    /// The scripts below only use syntax both shells accept (echo, a redirect to
    /// stderr, a non-zero exit code), so the same assertions run on Windows and
    /// on Unix instead of silently skipping one platform.
    fn shell(script: &str) -> Command {
        #[cfg(windows)]
        {
            let mut command = Command::new("cmd");
            command.arg("/C").arg(script);
            command
        }
        #[cfg(not(windows))]
        {
            let mut command = Command::new("/bin/sh");
            command.arg("-c").arg(script);
            command
        }
    }

    #[test]
    fn stderr_tail_is_bounded() {
        let mut tail = StderrTail::default();
        for i in 0..(STDERR_TAIL_LINES * 3) {
            tail.push(format!("line {i}"));
        }
        assert_eq!(tail.lines.len(), STDERR_TAIL_LINES);
        let joined = tail.join(10_000);
        assert!(joined.contains(&format!("line {}", STDERR_TAIL_LINES * 3 - 1)));
        assert!(!joined.contains("line 0"));
    }

    #[test]
    fn stderr_tail_truncates_from_the_front() {
        let mut tail = StderrTail::default();
        tail.push("a".repeat(100));
        let joined = tail.join(10);
        assert!(joined.starts_with("..."));
        assert_eq!(joined.chars().count(), 13);
    }

    #[test]
    fn missing_binary_maps_to_unavailable_code() {
        let mut command = Command::new("/nonexistent/ffmpeg-for-test");
        command.arg("-version");
        let err = ChildProcess::spawn(command, Stage::VideoEncoder, None).unwrap_err();
        assert_eq!(err.code, er_core::error::ErrorCode::MediaEncoderUnavailable);
        assert!(err.message.contains("not installed"), "{}", err.message);
    }

    #[test]
    fn stderr_is_drained_and_classified() {
        // cmd joins commands with &, sh with ; (where & would background them).
        #[cfg(windows)]
        let command = shell("echo Unknown encoder h264_magic 1>&2 & exit 3");
        #[cfg(not(windows))]
        let command = shell("echo Unknown encoder h264_magic >&2; exit 3");
        let mut process = ChildProcess::spawn(command, Stage::VideoEncoder, None).unwrap();
        let status = process.wait().unwrap();
        assert_eq!(status.code(), Some(3));
        // Give the stderr thread a moment to observe EOF and flush.
        std::thread::sleep(Duration::from_millis(50));
        let err = process.pipe_error("rejected the configuration");
        assert_eq!(err.code, er_core::error::ErrorCode::MediaEncoderUnavailable);
        assert!(err.detail.unwrap().contains("Unknown encoder"));
    }

    #[test]
    fn ensure_running_detects_immediate_exit() {
        #[cfg(windows)]
        let command = shell("echo boom 1>&2 & exit 1");
        #[cfg(not(windows))]
        let command = shell("echo boom >&2; exit 1");
        let mut process = ChildProcess::spawn(command, Stage::Capture, None).unwrap();
        let err = process
            .ensure_running(Duration::from_millis(500))
            .expect_err("process exited");
        assert_eq!(err.code, er_core::error::ErrorCode::MediaCaptureUnavailable);
    }

    #[test]
    fn ensure_running_returns_for_live_process() {
        // A child that stays alive for longer than the grace period.
        #[cfg(windows)]
        let command = shell("ping -n 3 127.0.0.1 >NUL");
        #[cfg(not(windows))]
        let command = shell("sleep 1");
        let mut process = ChildProcess::spawn(command, Stage::Capture, None).unwrap();
        process.ensure_running(Duration::from_millis(60)).unwrap();
    }

    #[test]
    fn stderr_hook_sees_lines() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        // Two lines from one child: the hook must see both, in order.
        #[cfg(windows)]
        let command = shell("echo pts_time:0.5 1>&2 & echo pts_time:1.5 1>&2");
        #[cfg(not(windows))]
        let command = shell("echo pts_time:0.5 >&2; echo pts_time:1.5 >&2");
        let mut process = ChildProcess::spawn(
            command,
            Stage::VideoDecoder,
            Some(Box::new(move |line: &str| {
                seen_clone.lock().unwrap().push(line.to_string());
            })),
        )
        .unwrap();
        process.wait().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let lines = seen.lock().unwrap().clone();
        assert_eq!(lines.len(), 2);
        assert!(lines[1].contains("pts_time:1.5"));
    }
}
