//! Child-process supervision for the bundled EasyTier core.

use crate::config::{SidecarConfig, SidecarError};
use crate::discovery::{default_probe, locate_binary};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::{Child, Command};

/// Injectable interface probe so tests do not need a real virtual network.
pub type Probe = Arc<dyn Fn(&SidecarConfig) -> Option<IpAddr> + Send + Sync>;

/// Observable state of the sidecar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SidecarState {
    /// Nothing running and no external network detected.
    Stopped,
    /// We own the child process.
    Running { pid: u32, ipv4: Option<IpAddr>, binary: PathBuf },
    /// An EasyTier network was already up; we reuse it and start nothing.
    External { ipv4: IpAddr },
}

impl SidecarState {
    pub fn is_active(&self) -> bool {
        !matches!(self, SidecarState::Stopped)
    }
}

/// Owns the sidecar child process.
pub struct EasyTierSidecar {
    config: SidecarConfig,
    state: SidecarState,
    child: Option<Child>,
    probe: Probe,
}

impl std::fmt::Debug for EasyTierSidecar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EasyTierSidecar")
            .field("state", &self.state)
            .field("network", &self.config.network_name)
            .finish()
    }
}

impl EasyTierSidecar {
    pub fn new(config: SidecarConfig) -> Self {
        Self::with_probe(config, Arc::new(default_probe))
    }

    pub fn with_probe(config: SidecarConfig, probe: Probe) -> Self {
        Self { config, state: SidecarState::Stopped, child: None, probe }
    }

    pub fn config(&self) -> &SidecarConfig {
        &self.config
    }

    pub fn state(&self) -> &SidecarState {
        &self.state
    }

    pub fn ipv4(&self) -> Option<IpAddr> {
        match &self.state {
            SidecarState::Running { ipv4, .. } => *ipv4,
            SidecarState::External { ipv4 } => Some(*ipv4),
            SidecarState::Stopped => None,
        }
    }

    /// Start the sidecar, or adopt an existing network.
    pub async fn start(&mut self) -> Result<IpAddr, SidecarError> {
        if let SidecarState::Running { pid, .. } = self.state {
            return Err(SidecarError::AlreadyRunning(pid));
        }
        self.config.validate()?;

        if self.config.reuse_existing {
            if let Some(ip) = (self.probe)(&self.config) {
                tracing::info!(%ip, "reusing the EasyTier network already present on this machine");
                self.state = SidecarState::External { ipv4: ip };
                return Ok(ip);
            }
        }

        let binary = locate_binary(self.config.binary.as_deref())?;
        tracing::info!(
            binary = %binary.display(),
            network = %self.config.network_name,
            "starting bundled EasyTier sidecar"
        );

        let mut command = Command::new(&binary);
        command
            .args(self.config.arguments())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            // No console window may flash on the user's desktop.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command
            .spawn()
            .map_err(|e| SidecarError::SpawnFailed(format!("{}: {e}", binary.display())))?;
        let pid = child.id().unwrap_or(0);

        // Drain the child's output so a chatty core can never block on a full pipe.
        if let Some(stdout) = child.stdout.take() {
            tokio::spawn(drain(stdout, "easytier"));
        }
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(drain(stderr, "easytier"));
        }

        let timeout = self.config.startup_timeout();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                self.child = None;
                self.state = SidecarState::Stopped;
                return Err(SidecarError::ExitedEarly(status.to_string()));
            }
            if let Some(ip) = (self.probe)(&self.config) {
                tracing::info!(%ip, pid, "sidecar network is up");
                self.state = SidecarState::Running { pid, ipv4: Some(ip), binary };
                self.child = Some(child);
                return Ok(ip);
            }
            if tokio::time::Instant::now() >= deadline {
                let _ = child.start_kill();
                let _ = child.wait().await;
                self.state = SidecarState::Stopped;
                return Err(SidecarError::StartupTimeout(timeout));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Stop a child we own. External networks are left untouched.
    pub async fn stop(&mut self) -> Result<(), SidecarError> {
        if let Some(mut child) = self.child.take() {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        }
        self.state = SidecarState::Stopped;
        Ok(())
    }
}

async fn drain<R>(reader: R, label: &'static str)
where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut lines = BufReader::new(reader).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        tracing::debug!(target: "er_sidecar", stream = label, "{line}");
    }
}

impl Drop for EasyTierSidecar {
    fn drop(&mut self) {
        // kill_on_drop covers the normal path; this keeps the intent explicit and
        // stops the child even if the owner panics.
        if let Some(child) = self.child.as_mut() {
            let _ = child.start_kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn config() -> SidecarConfig {
        SidecarConfig {
            network_secret: "test-secret-1234".to_string(),
            ipv4: Some("10.126.126.9".to_string()),
            startup_timeout_ms: 3_000,
            ..Default::default()
        }
    }

    fn probe_returning(ip: Option<IpAddr>) -> Probe {
        Arc::new(move |_: &SidecarConfig| ip)
    }

    #[cfg(unix)]
    fn write_script(body: &str) -> PathBuf {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!(
            "er-sidecar-proc-{}",
            er_core::ids::Id128::generate().encode()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("easytier-core");
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(body.as_bytes()).unwrap();
        drop(file);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[tokio::test]
    async fn adopts_an_existing_network_without_spawning() {
        let ip: IpAddr = "10.126.126.2".parse().unwrap();
        let mut sidecar = EasyTierSidecar::with_probe(config(), probe_returning(Some(ip)));
        let got = sidecar.start().await.unwrap();
        assert_eq!(got, ip);
        assert!(matches!(sidecar.state(), SidecarState::External { .. }));
        assert_eq!(sidecar.ipv4(), Some(ip));
        sidecar.stop().await.unwrap();
        assert_eq!(sidecar.state(), &SidecarState::Stopped);
    }

    #[tokio::test]
    async fn rejects_invalid_config_before_spawning() {
        let mut cfg = config();
        cfg.network_secret = "short".into();
        let mut sidecar = EasyTierSidecar::with_probe(cfg, probe_returning(None));
        let err = sidecar.start().await.unwrap_err();
        assert!(matches!(err, SidecarError::InvalidConfig(_)));
    }

    #[tokio::test]
    async fn reports_a_missing_binary() {
        let mut cfg = config();
        cfg.reuse_existing = false;
        cfg.binary = Some(PathBuf::from("/nonexistent/easytier-core"));
        let mut sidecar = EasyTierSidecar::with_probe(cfg, probe_returning(None));
        let err = sidecar.start().await.unwrap_err();
        assert!(matches!(err, SidecarError::BinaryNotFound(_)));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn starts_and_stops_a_child_process() {
        let script = write_script("#!/bin/sh\nexec sleep 30\n");
        let mut cfg = config();
        cfg.reuse_existing = false;
        cfg.binary = Some(script.clone());
        let ip: IpAddr = "10.126.126.9".parse().unwrap();
        let mut sidecar = EasyTierSidecar::with_probe(cfg, probe_returning(Some(ip)));
        let got = sidecar.start().await.unwrap();
        assert_eq!(got, ip);
        match sidecar.state() {
            SidecarState::Running { pid, ipv4, binary } => {
                assert!(*pid > 0);
                assert_eq!(*ipv4, Some(ip));
                assert_eq!(binary, &script);
            }
            other => panic!("expected Running, got {other:?}"),
        }
        let err = sidecar.start().await.unwrap_err();
        assert!(matches!(err, SidecarError::AlreadyRunning(_)));
        sidecar.stop().await.unwrap();
        assert_eq!(sidecar.state(), &SidecarState::Stopped);
        std::fs::remove_dir_all(script.parent().unwrap()).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn detects_a_child_that_exits_immediately() {
        let script = write_script("#!/bin/sh\necho boom >&2\nexit 3\n");
        let mut cfg = config();
        cfg.reuse_existing = false;
        cfg.binary = Some(script.clone());
        let mut sidecar = EasyTierSidecar::with_probe(cfg, probe_returning(None));
        let err = sidecar.start().await.unwrap_err();
        assert!(matches!(err, SidecarError::ExitedEarly(_)), "got {err:?}");
        assert_eq!(sidecar.state(), &SidecarState::Stopped);
        std::fs::remove_dir_all(script.parent().unwrap()).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn times_out_when_no_interface_appears() {
        let script = write_script("#!/bin/sh\nexec sleep 30\n");
        let mut cfg = config();
        cfg.reuse_existing = false;
        cfg.binary = Some(script.clone());
        cfg.startup_timeout_ms = 1_000;
        let mut sidecar = EasyTierSidecar::with_probe(cfg, probe_returning(None));
        let err = sidecar.start().await.unwrap_err();
        assert!(matches!(err, SidecarError::StartupTimeout(_)), "got {err:?}");
        assert_eq!(sidecar.state(), &SidecarState::Stopped);
        std::fs::remove_dir_all(script.parent().unwrap()).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probe_is_polled_until_the_interface_shows_up() {
        let script = write_script("#!/bin/sh\nexec sleep 30\n");
        let mut cfg = config();
        cfg.reuse_existing = false;
        cfg.binary = Some(script.clone());
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let probe: Probe = Arc::new(move |_: &SidecarConfig| {
            let n = counter.fetch_add(1, Ordering::SeqCst);
            if n >= 2 {
                Some("10.126.126.9".parse().unwrap())
            } else {
                None
            }
        });
        let mut sidecar = EasyTierSidecar::with_probe(cfg, probe);
        let ip = sidecar.start().await.unwrap();
        assert_eq!(ip.to_string(), "10.126.126.9");
        assert!(calls.load(Ordering::SeqCst) >= 3);
        sidecar.stop().await.unwrap();
        std::fs::remove_dir_all(script.parent().unwrap()).ok();
    }
}
