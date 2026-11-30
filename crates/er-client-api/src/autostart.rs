//! 开机自启（P8-T5）。
//!
//! 每个平台一套实现，但**接口只有一个**：装了就是装了，装不上就明确报错。
//!
//! macOS：写 `~/Library/LaunchAgents/com.easyremote.client.plist`（用户级，不需要管理员权限，
//! 也不像 SMAppService 那样要求签名后的 .app 包——我们现在的发布形态还没走到那一步）。
//! Windows / Android：尚未实现，返回明确错误而不是「假装成功」。

use std::path::{Path, PathBuf};

/// LaunchAgent 的标签（唯一标识，也是 plist 文件名）。
pub const LABEL: &str = "com.easyremote.client";

/// 自启配置的位置（macOS）。
///
/// `home` 可注入：测试用临时目录，生产用 `$HOME`。
pub fn plist_path(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
        .join(format!("{LABEL}.plist"))
}

/// 生成 plist 内容。
///
/// `program` 是客户端可执行文件的绝对路径；`--autostart` 让客户端知道
/// 「这次启动是登录触发的」，可以据此跳过欢迎页（不改变任何安全行为）。
pub fn render_plist(program: &Path) -> String {
    let program = program.display();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{program}</string>
        <string>--autostart</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <false/>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#
    )
}

/// 安装自启。已存在则覆盖（幂等）。
pub fn install(home: &Path, program: &Path) -> Result<PathBuf, String> {
    if !program.is_absolute() {
        return Err("program path must be absolute".to_string());
    }
    let path = plist_path(home);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create LaunchAgents dir: {err}"))?;
    }
    std::fs::write(&path, render_plist(program))
        .map_err(|err| format!("cannot write the launch agent: {err}"))?;
    Ok(path)
}

/// 卸载自启。文件不存在也算成功（幂等）。
pub fn uninstall(home: &Path) -> Result<(), String> {
    let path = plist_path(home);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("cannot remove the launch agent: {err}")),
    }
}

/// 当前是否已开启自启。
pub fn is_enabled(home: &Path) -> bool {
    plist_path(home).is_file()
}

/// 平台支持情况：不支持时调用方要把按钮灰掉并说明原因，而不是点了没反应。
pub fn support() -> &'static str {
    if cfg!(target_os = "macos") {
        "supported"
    } else {
        // Windows 需要写注册表 Run 键，Android 需要前台服务；两者都还没实现。
        "unsupported"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home() -> PathBuf {
        std::env::temp_dir().join(format!(
            "er-autostart-{}",
            er_core::ids::Id128::generate().encode()
        ))
    }

    #[test]
    fn install_writes_a_valid_launch_agent() {
        let home = temp_home();
        let program = Path::new("/Applications/EasyRemote.app/Contents/MacOS/easyremote");
        let path = install(&home, program).expect("install");
        assert!(path.is_file());
        let text = std::fs::read_to_string(&path).expect("read");
        assert!(text.contains(LABEL));
        assert!(text.contains("/Applications/EasyRemote.app/Contents/MacOS/easyremote"));
        assert!(text.contains("<key>RunAtLoad</key>"));
        assert!(text.contains("--autostart"));
        assert!(is_enabled(&home));
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn install_is_idempotent_and_uninstall_is_safe() {
        let home = temp_home();
        let program = Path::new("/opt/easyremote");
        install(&home, program).expect("first");
        install(&home, program).expect("second (idempotent)");
        uninstall(&home).expect("uninstall");
        assert!(!is_enabled(&home));
        // 再删一次也不报错。
        uninstall(&home).expect("uninstall again");
        std::fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn a_relative_program_path_is_rejected() {
        let home = temp_home();
        let error = install(&home, Path::new("easyremote")).expect_err("must reject");
        assert!(error.contains("absolute"), "{error}");
        assert!(!is_enabled(&home));
        std::fs::remove_dir_all(&home).ok();
    }
}
