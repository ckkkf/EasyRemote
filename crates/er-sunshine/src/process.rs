//! Child-process supervision and the pairing API for Sunshine.

use crate::config::{bundled_binary, SunshineConfig, SunshineError, PORT_BLOCK};
use std::path::PathBuf;
use std::time::Duration;
use tokio::process::{Child, Command};

/// Observable state of the Sunshine host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SunshineState {
    Stopped,
    /// We own the child process and the web UI answered.
    Running {
        pid: u32,
        binary: PathBuf,
        web_url: String,
    },
}

impl SunshineState {
    pub fn is_running(&self) -> bool {
        matches!(self, SunshineState::Running { .. })
    }
}

/// Owns one Sunshine process for one host.
pub struct SunshineHost {
    config: SunshineConfig,
    state: SunshineState,
    child: Option<Child>,
    client: reqwest::Client,
}

impl std::fmt::Debug for SunshineHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SunshineHost")
            .field("state", &self.state)
            .field("base_port", &self.config.base_port)
            .finish()
    }
}

impl SunshineHost {
    pub fn new(config: SunshineConfig) -> Result<Self, SunshineError> {
        let client = reqwest::Client::builder()
            .danger_accept_invalid_certs(true) // Sunshine uses a self-signed cert
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|e| SunshineError::Api(e.to_string()))?;
        Ok(Self {
            config,
            state: SunshineState::Stopped,
            child: None,
            client,
        })
    }

    pub fn config(&self) -> &SunshineConfig {
        &self.config
    }

    pub fn state(&self) -> &SunshineState {
        &self.state
    }

    pub fn web_url(&self) -> String {
        self.config.web_url()
    }

    /// Start Sunshine and wait until its web UI answers.
    /// 按配置拼好命令行并启动子进程。
    ///
    /// PIN 走 stdin（P6-T4）：不开管道时 Sunshine 读不到 PIN 就会一直等，
    /// 表现为「进程起来了但网页打不开」。
    fn spawn_child(
        &self,
        binary: &std::path::Path,
        config_path: &std::path::Path,
    ) -> Result<tokio::process::Child, SunshineError> {
        let mut command = Command::new(binary);
        command
            .arg(config_path)
            .stdin(if self.config.pin.is_some() {
                std::process::Stdio::piped()
            } else {
                std::process::Stdio::null()
            })
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        command
            .spawn()
            .map_err(|e| SunshineError::SpawnFailed(format!("{}: {e}", binary.display())))
    }

    /// 把配对 PIN 写进子进程 stdin（一行就够，Sunshine 每次配对读一行）。
    async fn feed_pin(&self, child: &mut tokio::process::Child) {
        let Some(pin) = self.config.pin.clone() else {
            return;
        };
        let Some(mut stdin) = child.stdin.take() else {
            return;
        };
        use tokio::io::AsyncWriteExt;
        if let Err(err) = stdin.write_all(format!("{pin}\n").as_bytes()).await {
            tracing::warn!(error = %err, "cannot feed the pairing pin to Sunshine");
        }
        let _ = stdin.flush().await;
    }

    pub async fn start(&mut self) -> Result<u32, SunshineError> {
        if let SunshineState::Running { pid, .. } = self.state {
            return Ok(pid);
        }
        self.config.validate()?;
        // 端口冲突要在 spawn 之前发现：Sunshine 抢不到端口会静默半启动。
        let web_ui = self
            .config
            .base_port
            .saturating_add(PORT_BLOCK.web_ui_offset as u16);
        if port_in_use(web_ui) {
            return Err(SunshineError::PortConflict(web_ui));
        }
        let config_path = self.config.write()?;
        let binary = bundled_binary(self.config.binary.as_deref())?;

        tracing::info!(
            binary = %binary.display(),
            config = %config_path.display(),
            base_port = self.config.base_port,
            "starting Sunshine"
        );

        // 凭据文件为空时，首次启动必须是那次会写凭据并退出的 "--creds" 调用。
        if !self.credentials_present() {
            self.write_credentials(&binary, &config_path).await?;
        }
        let mut child = self.spawn_child(&binary, &config_path)?;
        let pid = child.id().unwrap_or(0);
        self.feed_pin(&mut child).await;
        take_output(&mut child);

        let timeout = Duration::from_millis(self.config.startup_timeout_ms.max(3_000));
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                self.state = SunshineState::Stopped;
                return Err(SunshineError::ExitedEarly(status.to_string()));
            }
            if self.web_ui_ready().await {
                let web_url = self.config.web_url();
                self.state = SunshineState::Running {
                    pid,
                    binary,
                    web_url,
                };
                self.child = Some(child);
                tracing::info!(pid, "Sunshine is up");
                return Ok(pid);
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = child.start_kill();
                let _ = child.wait().await;
                self.state = SunshineState::Stopped;
                return Err(SunshineError::StartupTimeout(timeout));
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }

    /// Whether the state file already carries credentials.
    fn credentials_present(&self) -> bool {
        match std::fs::read_to_string(self.config.state_path()) {
            Ok(text) => text.contains("\"password\""),
            Err(_) => false,
        }
    }

    /// Run the one-shot credential writer. Sunshine exits right after writing
    /// them, which is why this cannot be part of the long-running launch.
    async fn write_credentials(
        &self,
        binary: &std::path::Path,
        config_path: &std::path::Path,
    ) -> Result<(), SunshineError> {
        tracing::info!("writing Sunshine web credentials");
        let status = Command::new(binary)
            .arg(config_path)
            .arg("--creds")
            .arg(&self.config.username)
            .arg(&self.config.password)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .map_err(|e| SunshineError::SpawnFailed(format!("{}: {e}", binary.display())))?;
        if !status.success() {
            return Err(SunshineError::SpawnFailed(format!(
                "credential setup exited with {status}"
            )));
        }
        Ok(())
    }

    /// True when the web UI answers (any status counts: Sunshine redirects to the
    /// login page, which is exactly the "I am alive" signal we need).
    async fn web_ui_ready(&self) -> bool {
        let url = self.config.web_url();
        self.client.get(&url).send().await.is_ok()
    }

    /// Pair a client by PIN through Sunshine's web API.
    ///
    /// The PIN is the four digit code Sunshine shows in its web UI; the client
    /// derives it from the user's code in our own pairing flow.
    pub async fn pair(&self, pin: &str, client_name: &str) -> Result<(), SunshineError> {
        let url = format!(
            "https://{}:{}/api/pin",
            self.config.address,
            PORT_BLOCK.web_ui(self.config.base_port)
        );
        let response = self
            .client
            .post(&url)
            .basic_auth(&self.config.username, Some(&self.config.password))
            .json(&serde_json::json!({ "pin": pin, "name": client_name }))
            .send()
            .await
            .map_err(|e| SunshineError::Api(e.to_string()))?;
        if response.status().is_success() {
            Ok(())
        } else {
            Err(SunshineError::Api(format!(
                "pairing rejected: HTTP {}",
                response.status()
            )))
        }
    }

    /// Stop the child we own.
    pub async fn stop(&mut self) -> Result<(), SunshineError> {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        }
        self.state = SunshineState::Stopped;
        Ok(())
    }
}

impl SunshineHost {
    /// 崩溃后自动重启（P6-T6）：指数退避 1s/2s/4s，连续 3 次失败就放弃并报错。
    ///
    /// 「放弃」是刻意的：无限重启会把 CPU 和日志刷满，而用户看到的仍然是黑屏。
    pub async fn start_supervised(&mut self, max_attempts: u32) -> Result<u32, SunshineError> {
        let mut attempt = 0;
        loop {
            match self.start().await {
                Ok(pid) => return Ok(pid),
                Err(err) => {
                    attempt += 1;
                    if attempt >= max_attempts {
                        tracing::error!(attempts = attempt, error = %err, "giving up on Sunshine");
                        return Err(SunshineError::RestartExhausted(attempt));
                    }
                    let backoff = Duration::from_secs(1 << (attempt - 1).min(3));
                    tracing::warn!(
                        attempt,
                        backoff_ms = backoff.as_millis() as u64,
                        error = %err,
                        "Sunshine did not start; retrying"
                    );
                    tokio::time::sleep(backoff).await;
                }
            }
        }
    }
}

/// 端口是否已被占用（绑定测试，不依赖平台工具）。
fn port_in_use(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_err()
}

/// 子进程日志脱敏（P6-T9）：PIN、口令、证书路径一律不出现在 tracing 里。
///
/// Sunshine 的日志格式不归我们控制，所以按关键词兜底过滤——宁可少记一行，
/// 也不要把凭据写进日志（R5）。
pub fn redact_line(line: &str) -> String {
    let lowered = line.to_ascii_lowercase();
    let sensitive = [
        "pin",
        "password",
        "passwd",
        "secret",
        "certificate",
        "private key",
        "creds",
    ];
    if sensitive.iter().any(|needle| lowered.contains(needle)) {
        return "[redacted sunshine log line]".to_string();
    }
    line.to_string()
}
async fn drain<R>(reader: R)
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        // 脱敏后再进 tracing（P6-T9）。
        let safe = redact_line(trimmed);
        tracing::debug!(target: "er_sunshine", "{safe}");
    }
}

impl Drop for SunshineHost {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.start_kill();
        }
    }
}

/// 把子进程的 stdout/stderr 接到日志，避免管道写满导致子进程卡住。
fn take_output(child: &mut tokio::process::Child) {
    if let Some(stdout) = child.stdout.take() {
        tokio::spawn(drain(stdout));
    }
    if let Some(stderr) = child.stderr.take() {
        tokio::spawn(drain(stderr));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 分配一个空闲的基础端口：默认的 57989 在本机常被真实 Sunshine 占用，
    /// 而 P6-T6 的端口冲突检测会（正确地）拒绝启动。
    ///
    /// 每个测试从**互不相同的起点**开始扫，避免并行用例抢到同一对端口（那会让
    /// 端口冲突检测误伤兄弟用例）。
    fn free_base_port() -> u16 {
        use std::sync::atomic::{AtomicU16, Ordering};
        static NEXT: AtomicU16 = AtomicU16::new(0);
        let offset = NEXT.fetch_add(11, Ordering::Relaxed) % 300;
        let start = 21_000 + offset * 100;
        for candidate in start..start + 100 {
            let web_ui = candidate + 1;
            if std::net::TcpListener::bind(("127.0.0.1", candidate)).is_ok()
                && std::net::TcpListener::bind(("127.0.0.1", web_ui)).is_ok()
            {
                return candidate;
            }
        }
        panic!("no free port pair found near {start}");
    }

    fn config(work_dir: PathBuf) -> SunshineConfig {
        SunshineConfig {
            password: "host-password-123".to_string(),
            work_dir,
            base_port: free_base_port(),
            startup_timeout_ms: 2_000,
            ..Default::default()
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "er-sunshine-{tag}-{}",
            er_core::ids::Id128::generate().encode()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn reports_a_missing_binary() {
        let dir = temp_dir("missing");
        let mut cfg = config(dir.clone());
        cfg.binary = Some(PathBuf::from("/nope/sunshine"));
        let mut host = SunshineHost::new(cfg).unwrap();
        let err = host.start().await.unwrap_err();
        assert!(matches!(err, SunshineError::BinaryNotFound(_)));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn detects_a_child_that_exits_immediately() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("early");
        let bin = dir.join("sunshine");
        let mut file = std::fs::File::create(&bin).unwrap();
        file.write_all(b"#!/bin/sh\necho boom >&2\nexit 2\n")
            .unwrap();
        drop(file);
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        // 凭据已在 state.json 里时才会直接拉起进程；否则 start() 先跑一次性的 --creds。
        std::fs::write(dir.join("state.json"), r#"{"password":"x"}"#).unwrap();

        let mut cfg = config(dir.clone());
        cfg.binary = Some(bin);
        let mut host = SunshineHost::new(cfg).unwrap();
        let err = host.start().await.unwrap_err();
        assert!(matches!(err, SunshineError::ExitedEarly(_)), "got {err:?}");
        assert!(!host.state().is_running());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn times_out_when_the_web_ui_never_answers() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("timeout");
        let bin = dir.join("sunshine");
        let mut file = std::fs::File::create(&bin).unwrap();
        file.write_all(b"#!/bin/sh\nexec sleep 30\n").unwrap();
        drop(file);
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

        let mut cfg = config(dir.clone());
        cfg.binary = Some(bin);
        cfg.startup_timeout_ms = 1_500;
        let mut host = SunshineHost::new(cfg).unwrap();
        let err = host.start().await.unwrap_err();
        assert!(
            matches!(err, SunshineError::StartupTimeout(_)),
            "got {err:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn feeds_the_pairing_pin_through_stdin() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("pin");
        let bin = dir.join("sunshine");
        let captured = dir.join("pin.txt");
        // 桩程序：把 stdin 的第一行写进文件，然后退出。
        let script = format!(
            "#!/bin/sh\nread -r line\necho \"$line\" > {}\nexit 0\n",
            captured.display()
        );
        let mut file = std::fs::File::create(&bin).unwrap();
        file.write_all(script.as_bytes()).unwrap();
        drop(file);
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("state.json"), r#"{"password":"x"}"#).unwrap();

        let mut cfg = config(dir.clone());
        cfg.binary = Some(bin);
        cfg.pin = Some("1234".to_string());
        cfg.startup_timeout_ms = 1_500;
        let mut host = SunshineHost::new(cfg).unwrap();
        // 桩不提供 web UI，start() 会超时；但 PIN 必须已经写进 stdin。
        let _ = host.start().await;
        let written = std::fs::read_to_string(&captured).unwrap_or_default();
        assert_eq!(
            written.trim(),
            "1234",
            "pin must reach the child through stdin"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn the_web_url_uses_the_derived_port() {
        let dir = temp_dir("url");
        let cfg = config(dir.clone());
        let expected = format!(":{}", cfg.base_port + 1);
        let host = SunshineHost::new(cfg).unwrap();
        assert!(host.web_url().contains(&expected), "{}", host.web_url());
        std::fs::remove_dir_all(&dir).ok();
    }
}
