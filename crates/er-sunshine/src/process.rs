//! Child-process supervision and the pairing API for Sunshine.

use crate::config::{locate_binary, SunshineConfig, SunshineError, PORT_BLOCK};
use std::path::PathBuf;
use std::time::Duration;
use tokio::process::{Child, Command};

/// Observable state of the Sunshine host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SunshineState {
    Stopped,
    /// We own the child process and the web UI answered.
    Running { pid: u32, binary: PathBuf, web_url: String },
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
        Ok(Self { config, state: SunshineState::Stopped, child: None, client })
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
    pub async fn start(&mut self) -> Result<u32, SunshineError> {
        if let SunshineState::Running { pid, .. } = self.state {
            return Ok(pid);
        }
        self.config.validate()?;
        let config_path = self.config.write()?;
        let binary = locate_binary(self.config.binary.as_deref())?;

        tracing::info!(
            binary = %binary.display(),
            config = %config_path.display(),
            base_port = self.config.base_port,
            "starting Sunshine"
        );

        let mut command = Command::new(&binary);
        // Sunshine keeps its web credentials in the state file, not in the
        // config. When that file has none, the first launch has to be the
        // one-shot "--creds" invocation, which writes them and exits; only then
        // does a normal launch serve the web API with authentication.
        if !self.credentials_present() {
            self.write_credentials(&binary, &config_path).await?;
        }

        command
            .arg(&config_path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command
            .spawn()
            .map_err(|e| SunshineError::SpawnFailed(format!("{}: {e}", binary.display())))?;
        let pid = child.id().unwrap_or(0);

        if let Some(stdout) = child.stdout.take() {
            tokio::spawn(drain(stdout));
        }
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(drain(stderr));
        }

        let timeout = Duration::from_millis(self.config.startup_timeout_ms.max(3_000));
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                self.state = SunshineState::Stopped;
                return Err(SunshineError::ExitedEarly(status.to_string()));
            }
            if self.web_ui_ready().await {
                let web_url = self.config.web_url();
                self.state = SunshineState::Running { pid, binary, web_url };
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
        match self.client.get(&url).send().await {
            Ok(_) => true,
            Err(_) => false,
        }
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
            Err(SunshineError::Api(format!("pairing rejected: HTTP {}", response.status())))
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
        tracing::debug!(target: "er_sunshine", "{trimmed}");
    }
}

impl Drop for SunshineHost {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.start_kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(work_dir: PathBuf) -> SunshineConfig {
        SunshineConfig {
            password: "host-password-123".to_string(),
            work_dir,
            base_port: 57_989,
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
        file.write_all(b"#!/bin/sh\necho boom >&2\nexit 2\n").unwrap();
        drop(file);
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();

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
        assert!(matches!(err, SunshineError::StartupTimeout(_)), "got {err:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn the_web_url_uses_the_derived_port() {
        let dir = temp_dir("url");
        let host = SunshineHost::new(config(dir.clone())).unwrap();
        assert!(host.web_url().contains(":57990/"), "{}", host.web_url());
        std::fs::remove_dir_all(&dir).ok();
    }
}