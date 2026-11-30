//! Flutter 客户端的 Rust 门面（P8-T1）。
//!
//! 设计原则：**只做转发与序列化**，不重新实现控制面客户端——真正的 HTTP 逻辑在
//! `er-agent::control::ControlClient` 里（R1：同一意图只写一次）。
//!
//! 为什么单独开一个 crate：`flutter_rust_bridge` 的代码生成只认「薄门面」——
//! 输入输出必须是可序列化的简单类型，不能把 `ControlClient` 内部状态暴露给 Dart。
//!
//! 边界：
//! * 不含 UI 状态机（在 Dart 侧 `ConnectMachine`）；
//! * 不做重试（由 Dart 状态机决定）；
//! * 每个入口都把结果折叠成 `Result<T, String>`（FRB 只认简单错误类型）。

pub mod autostart;
pub mod integrity;
pub mod perf;
pub mod tray;

use er_control_client::ControlClient;
use er_core::error::EasyRemoteError;
use er_proto::api::{DeviceDto, TokenPair};

/// 门面持有的客户端句柄。
pub struct ClientHandle {
    client: ControlClient,
}

impl ClientHandle {
    /// 建句柄；`base_url` 例如 `https://api.example.com`。
    pub fn new(base_url: impl Into<String>) -> Result<Self, String> {
        let client = ControlClient::new(base_url).map_err(message)?;
        Ok(Self { client })
    }

    /// 登录（邮箱或用户名），成功后句柄内部保存令牌。
    pub async fn login(&mut self, identifier: &str, password: &str) -> Result<TokenPair, String> {
        self.client
            .login(identifier, password)
            .await
            .map_err(message)
    }

    /// 设备列表第一页。
    pub async fn list_devices(&mut self) -> Result<Vec<DeviceDto>, String> {
        let page = self.client.list_devices().await.map_err(message)?;
        Ok(page.items)
    }

    /// 已保存的访问令牌（Dart 侧存进系统密钥库）。
    pub fn access_token(&self) -> Option<String> {
        self.client.access_token().map(|token| token.to_string())
    }
}

/// 权限快照（P8-T7 的探测端）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PermissionSnapshot {
    /// `granted` / `denied` / `unknown`。
    pub screen_recording: &'static str,
    pub accessibility: &'static str,
}

/// 探测当前机器的被控权限。
///
/// 探测不到就是 `unknown`——不假装成功（与 `er-sunshine::permissions` 同一语义）。
pub fn permission_snapshot() -> PermissionSnapshot {
    let status = er_sunshine::permissions::probe();
    PermissionSnapshot {
        screen_recording: access_str(status.screen_recording),
        accessibility: access_str(status.accessibility),
    }
}

fn access_str(access: er_sunshine::permissions::Access) -> &'static str {
    use er_sunshine::permissions::Access;
    match access {
        Access::Granted => "granted",
        Access::Denied => "denied",
        Access::Unknown => "unknown",
    }
}

/// 把错误折叠成给 Dart 的字符串：只保留错误码与安全文案，不带内部细节（R5）。
fn message(error: EasyRemoteError) -> String {
    format!("{}|{}", error.code.token(), error.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_folded_to_code_and_message() {
        let error = EasyRemoteError::new(er_core::error::ErrorCode::DeviceOffline, "offline");
        let folded = message(error);
        assert!(folded.starts_with("ER-2002|"), "{folded}");
        assert!(folded.ends_with("offline"));
    }

    #[test]
    fn permission_snapshot_serialises_to_the_dart_contract() {
        let snapshot = PermissionSnapshot {
            screen_recording: "denied",
            accessibility: "unknown",
        };
        let json = serde_json::to_string(&snapshot).expect("serialise");
        assert!(json.contains("\"screen_recording\":\"denied\""), "{json}");
        assert!(json.contains("\"accessibility\":\"unknown\""), "{json}");
    }

    #[test]
    fn a_handle_can_be_created_without_network_io() {
        // 构造只解析 URL，不发请求——所以离线也能测。
        let handle = ClientHandle::new("http://127.0.0.1:9").expect("handle");
        assert!(handle.access_token().is_none());
    }

    #[tokio::test]
    async fn an_unreachable_control_plane_folds_into_a_message() {
        // 9 端口基本不会有人监听：连接立刻被拒，不需要真网络。
        let mut handle = ClientHandle::new("http://127.0.0.1:9").expect("handle");
        let error = handle
            .login("a@b.c", "password-123")
            .await
            .expect_err("must fail");
        assert!(!error.is_empty());
    }
}

/// 校验更新清单（P10-T6）。
///
/// 客户端**必须先验签再下载安装**：只校验 sha256 不够——攻击者能同时改包和哈希。
/// 验签用的是编译进二进制的公钥，服务器被攻破也换不掉它。
///
/// **现状（2026-11-30）**：这个函数只有测试在调，**没有生产调用方**——
/// 客户端还没有「检查更新」的流程（见 known-gaps G36）。
/// 也就是说「验签」这道闸已经造好了，但还没有人走过它。
/// 在接上之前，**不要以为更新是被校验过的**。
pub fn verify_update_manifest(
    manifest: &er_proto::api::UpdateManifestDto,
    public_key: &[u8; 32],
) -> std::result::Result<(), String> {
    use base64::Engine;
    let signature = base64::engine::general_purpose::STANDARD
        .decode(&manifest.signature)
        .map_err(|_| "signature is not valid base64".to_string())?;
    let signature: [u8; 64] = signature
        .try_into()
        .map_err(|_| "signature must be 64 bytes".to_string())?;
    let canonical = er_proto::update::canonical(
        &manifest.platform,
        &manifest.version,
        &manifest.sha256,
        &manifest.url,
    );
    er_crypto::identity::DeviceIdentity::verify(public_key, canonical.as_bytes(), &signature)
        .map_err(|_| "update manifest signature does not match".to_string())
}

/// 客户端安全姿态（P8-T9）。
///
/// 只做**可观测**：检测到调试器或未 strip 时上报，不据此阻断用户
/// （阻断会误伤开发者与安全研究，且攻击者能绕过；上报才能发现问题）。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SecurityPosture {
    /// 是否检测到调试器附加。
    pub debugger_attached: bool,
    /// 当前构建是否带调试符号（release 应 strip）。
    pub debug_symbols: bool,
}

/// 采集当前进程的安全姿态。
pub fn security_posture() -> SecurityPosture {
    SecurityPosture {
        debugger_attached: debugger_attached(),
        debug_symbols: cfg!(debug_assertions),
    }
}

#[cfg(target_os = "macos")]
/// `struct kinfo_proc` 里几个关键字段的字节偏移（64 位）。
///
/// 这些偏移**不是猜的**：`sysctl(KERN_PROC_PID)` 返回 648 字节，
/// 实测本进程 pid 落在偏移 40（`p_pid`），由此可反推
/// `p_un`(16) + `p_vmspace`(8) + `p_sigacts`(8) = 32 之后就是 `p_flag`。
/// `debugger_detection_reads_the_documented_offsets` 会重新验证一遍——
/// 哪天系统改了布局，测试会先红。
const P_FLAG_OFFSET: usize = 32;
/// `p_pid` 的偏移：**只给测试用**，用来校验前缀布局没变。
#[cfg(test)]
const P_PID_OFFSET: usize = 40;
/// `sizeof(struct kinfo_proc)`（64 位 macOS）。缓冲区小于它 sysctl 会返回 ENOMEM。
const KINFO_PROC_SIZE: usize = 648;

#[cfg(target_os = "macos")]
fn debugger_attached() -> bool {
    // macOS：sysctl(KERN_PROC_PID) 的 p_flag 里 P_TRACED 表示被调试器附加。
    //
    // 用**字节缓冲区 + 显式偏移**而不是手写 #[repr(C)] 结构体：
    // 结构体布局要和内核逐字段对齐，写错一个字段就会读到别的字段上。
    // 之前那版就把 p_flag 放在了偏移 40——那里实际是 p_pid，
    // 结果是永远返回「没有调试器」，一个静默的假阴性。
    extern "C" {
        fn sysctl(
            name: *const i32,
            namelen: u32,
            oldp: *mut u8,
            oldlenp: *mut usize,
            newp: *mut u8,
            newlen: usize,
        ) -> i32;
    }

    const CTL_KERN: i32 = 1;
    const KERN_PROC: i32 = 14;
    const KERN_PROC_PID: i32 = 1;
    const P_TRACED: i32 = 0x0000_0800;

    let mib = [
        CTL_KERN,
        KERN_PROC,
        KERN_PROC_PID,
        std::process::id() as i32,
    ];
    let mut buf = [0u8; KINFO_PROC_SIZE];
    let mut size = KINFO_PROC_SIZE;
    let status = unsafe {
        sysctl(
            mib.as_ptr(),
            mib.len() as u32,
            buf.as_mut_ptr(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if status != 0 || size < P_FLAG_OFFSET + 4 {
        return false;
    }
    let mut raw = [0u8; 4];
    raw.copy_from_slice(&buf[P_FLAG_OFFSET..P_FLAG_OFFSET + 4]);
    i32::from_ne_bytes(raw) & P_TRACED != 0
}
#[cfg(not(target_os = "macos"))]
fn debugger_attached() -> bool {
    // 其它平台暂不探测：返回 false 而不是瞎猜 true。
    false
}

#[cfg(test)]
mod posture_tests {
    use super::*;

    /// 用 sysctl 真读一次 `kinfo_proc`，验证偏移假设。
    ///
    /// 为什么值得写：这套偏移是手写的，写错了不会崩，只会**静默读到别的字段**——
    /// 上一版就把 `p_flag` 放在了 `p_pid` 的位置，于是「有没有调试器」永远是 false。
    /// 这条用例拿本进程 pid 反查：pid 出现在 40，说明前缀布局（16+8+8）没错，
    /// 也就说明 `p_flag` 在 32。
    #[cfg(target_os = "macos")]
    #[test]
    fn debugger_detection_reads_the_documented_offsets() {
        extern "C" {
            fn sysctl(
                name: *const i32,
                namelen: u32,
                oldp: *mut u8,
                oldlenp: *mut usize,
                newp: *mut u8,
                newlen: usize,
            ) -> i32;
        }
        let mib = [1, 14, 1, std::process::id() as i32];
        let mut buf = [0u8; KINFO_PROC_SIZE];
        let mut size = KINFO_PROC_SIZE;
        let status = unsafe {
            sysctl(
                mib.as_ptr(),
                4,
                buf.as_mut_ptr(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        assert_eq!(status, 0, "sysctl(KERN_PROC_PID) must succeed");
        assert_eq!(size, KINFO_PROC_SIZE, "kinfo_proc size changed");

        let mut raw = [0u8; 4];
        raw.copy_from_slice(&buf[P_PID_OFFSET..P_PID_OFFSET + 4]);
        assert_eq!(
            i32::from_ne_bytes(raw),
            std::process::id() as i32,
            "p_pid must sit at offset {}; if this fails the layout changed",
            P_PID_OFFSET
        );
    }

    /// 没被调试时应当报 false。
    #[test]
    fn posture_reports_no_debugger_for_a_normal_test_run() {
        // 若在 lldb 下跑测试，这条会失败——那种情况请忽略本断言。
        assert!(!security_posture().debugger_attached);
    }

    #[test]
    fn posture_reports_debug_builds_as_unstripped() {
        let posture = security_posture();
        // 测试是 debug 构建，所以必然带符号。
        assert!(posture.debug_symbols);
    }

    #[test]
    fn posture_serialises_for_reporting() {
        let posture = SecurityPosture {
            debugger_attached: true,
            debug_symbols: false,
        };
        let json = serde_json::to_string(&posture).expect("serialise");
        assert!(json.contains("\"debugger_attached\":true"), "{json}");
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;

    fn manifest(
        identity: &er_crypto::identity::DeviceIdentity,
    ) -> er_proto::api::UpdateManifestDto {
        use base64::Engine;
        let canonical =
            er_proto::update::canonical("macos", "1.4.0", &"a".repeat(64), "https://dl/x.dmg");
        let signature =
            base64::engine::general_purpose::STANDARD.encode(identity.sign(canonical.as_bytes()));
        er_proto::api::UpdateManifestDto {
            platform: "macos".into(),
            version: "1.4.0".into(),
            url: "https://dl/x.dmg".into(),
            sha256: "a".repeat(64),
            signature,
            notes_url: None,
            available: true,
            mandatory: false,
        }
    }

    #[test]
    fn a_signed_manifest_verifies_and_tampering_fails() {
        let identity = er_crypto::identity::DeviceIdentity::generate();
        let key = identity.public_key();
        let good = manifest(&identity);
        assert!(verify_update_manifest(&good, &key).is_ok());

        // 改 sha256 → 验不过（这正是只校验哈希挡不住的攻击）。
        let mut tampered = good.clone();
        tampered.sha256 = "b".repeat(64);
        assert!(verify_update_manifest(&tampered, &key).is_err());

        // 改 url → 验不过。
        let mut redirected = good.clone();
        redirected.url = "https://evil/x.dmg".into();
        assert!(verify_update_manifest(&redirected, &key).is_err());

        // 换公钥 → 验不过。
        let other = er_crypto::identity::DeviceIdentity::generate();
        assert!(verify_update_manifest(&good, &other.public_key()).is_err());
    }
}
