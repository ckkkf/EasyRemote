//! 托盘模型（P8-T4）：菜单项与动作在这里定义，原生层只负责渲染与点击派发。
//!
//! 为什么先做模型：菜单文案、可用性、状态映射是**纯逻辑**，可以完整测试；
//! 原生托盘（macOS NSStatusItem / Windows Shell_NotifyIcon）只是把这些项画出来。
//! 本机没有 Xcode，原生层暂时做不了——但模型先定下来，原生层接的时候不用再改语义。

/// 托盘上的一个动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    /// 打开主窗口。
    OpenMain,
    /// 暂停/恢复接受远控。
    SetPaused(bool),
    /// 同意一次待处理的连接申请。
    Approve(String),
    /// 拒绝一次待处理的连接申请。
    Deny(String),
    /// 打开「输入连接码」窗口（连接方式为 password 时）。
    PromptPin(String),
    /// 退出应用。
    Quit,
}

/// 一个菜单项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayItem {
    /// 展示文案（中文）。
    pub label: String,
    /// 是否可点（不可点时原生层要灰掉）。
    pub enabled: bool,
    /// 点击后派发的动作；分隔线为 None。
    pub action: Option<TrayAction>,
}

impl TrayItem {
    fn separator() -> Self {
        Self {
            label: String::new(),
            enabled: false,
            action: None,
        }
    }
}

/// 待处理的连接申请。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRequest {
    pub session_id: String,
    pub controller_name: String,
    /// 连接方式：approval / password / unattended。
    pub policy: String,
}

/// 托盘状态。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayState {
    pub paused: bool,
    pub online: bool,
    pub signed_in: bool,
    pub pending: Option<PendingRequest>,
}

/// 生成菜单。顺序固定：状态 → 主操作 → 待处理申请 → 退出。
pub fn menu(state: &TrayState) -> Vec<TrayItem> {
    let mut items = Vec::with_capacity(8);

    let status = if !state.signed_in {
        "未登录"
    } else if !state.online {
        "离线"
    } else if state.paused {
        "已暂停接受远控"
    } else {
        "在线，可接受远控"
    };
    items.push(TrayItem {
        label: status.to_string(),
        enabled: false,
        action: None,
    });
    items.push(TrayItem::separator());

    items.push(TrayItem {
        label: "打开主窗口".into(),
        enabled: true,
        action: Some(TrayAction::OpenMain),
    });
    items.push(TrayItem {
        label: if state.paused {
            "恢复接受远控".into()
        } else {
            "暂停接受远控".into()
        },
        // 没登录时改这个开关没有意义。
        enabled: state.signed_in,
        action: Some(TrayAction::SetPaused(!state.paused)),
    });

    if let Some(pending) = &state.pending {
        items.push(TrayItem::separator());
        items.push(TrayItem {
            label: format!("{} 请求连接", pending.controller_name),
            enabled: false,
            action: None,
        });
        if pending.policy == "password" {
            items.push(TrayItem {
                label: "输入连接码…".into(),
                enabled: true,
                action: Some(TrayAction::PromptPin(pending.session_id.clone())),
            });
        }
        // 一键同意只对**明确知道**的策略开放。
        // 以前写的是 `policy != "password"`——服务端将来新增一种需要人工确认的策略时，
        // 这里会自动给它开一个一键同意，等于 fail-open。现在改成允许列表：
        // 不认识的策略一律不给一键同意（用户还能在主窗口里处理）。
        let one_click_approve = matches!(pending.policy.as_str(), "approval" | "unattended");
        items.push(TrayItem {
            label: "同意".into(),
            enabled: one_click_approve,
            action: Some(TrayAction::Approve(pending.session_id.clone())),
        });
        items.push(TrayItem {
            label: "拒绝".into(),
            enabled: true,
            action: Some(TrayAction::Deny(pending.session_id.clone())),
        });
    }

    items.push(TrayItem::separator());
    items.push(TrayItem {
        label: "退出 EasyRemote".into(),
        enabled: true,
        action: Some(TrayAction::Quit),
    });
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(state: &TrayState) -> Vec<String> {
        menu(state)
            .into_iter()
            .filter(|item| !item.label.is_empty())
            .map(|item| item.label)
            .collect()
    }

    /// 分隔符不能出现在首尾、也不能连续两条——这是菜单最常见的显示 bug。
    #[test]
    fn separators_never_appear_at_the_edges_or_twice_in_a_row() {
        let cases = [
            TrayState::default(),
            TrayState {
                signed_in: true,
                online: true,
                ..Default::default()
            },
            TrayState {
                signed_in: true,
                online: true,
                pending: Some(PendingRequest {
                    session_id: "s1".into(),
                    controller_name: "MacBook".into(),
                    policy: "approval".into(),
                }),
                ..Default::default()
            },
        ];
        for state in cases {
            let items = menu(&state);
            assert!(!items.is_empty());
            assert!(
                !items[0].label.is_empty(),
                "menu must not start with a separator"
            );
            assert!(
                !items[items.len() - 1].label.is_empty(),
                "menu must not end with a separator"
            );
            for pair in items.windows(2) {
                assert!(
                    !(pair[0].label.is_empty() && pair[1].label.is_empty()),
                    "two separators in a row"
                );
            }
        }
    }

    /// 不认识的策略**不给一键同意**：fail-closed。
    /// 服务端以后加一种「必须人工确认」的策略时，旧客户端不能自动放行。
    #[test]
    fn an_unknown_policy_does_not_offer_one_click_approve() {
        let state = TrayState {
            signed_in: true,
            online: true,
            pending: Some(PendingRequest {
                session_id: "s1".into(),
                controller_name: "MacBook".into(),
                policy: "some_future_policy".into(),
            }),
            ..Default::default()
        };
        let approve = menu(&state)
            .into_iter()
            .find(|item| item.label == "同意")
            .expect("approve item");
        assert!(
            !approve.enabled,
            "unknown policy must not be one-click approved"
        );
    }

    #[test]
    fn the_first_line_reports_the_real_state() {
        let mut state = TrayState::default();
        assert_eq!(labels(&state)[0], "未登录");
        state.signed_in = true;
        assert_eq!(labels(&state)[0], "离线");
        state.online = true;
        assert_eq!(labels(&state)[0], "在线，可接受远控");
        state.paused = true;
        assert_eq!(labels(&state)[0], "已暂停接受远控");
    }

    #[test]
    fn the_pause_item_flips_with_state() {
        let state = TrayState {
            signed_in: true,
            online: true,
            ..TrayState::default()
        };
        let pause = menu(&state)
            .into_iter()
            .find(|item| item.label.contains("暂停"))
            .expect("pause item");
        assert_eq!(pause.action, Some(TrayAction::SetPaused(true)));

        let paused = TrayState {
            paused: true,
            ..state
        };
        let resume = menu(&paused)
            .into_iter()
            .find(|item| item.label.contains("恢复"))
            .expect("resume item");
        assert_eq!(resume.action, Some(TrayAction::SetPaused(false)));
    }

    #[test]
    fn a_pending_request_shows_approve_and_deny() {
        let state = TrayState {
            signed_in: true,
            online: true,
            pending: Some(PendingRequest {
                session_id: "ses_1".into(),
                controller_name: "Alice 的 MacBook".into(),
                policy: "approval".into(),
            }),
            ..TrayState::default()
        };
        let items = menu(&state);
        assert!(items.iter().any(|item| item.label == "同意"));
        assert!(items.iter().any(|item| item.label == "拒绝"));
        // approval 方式没有连接码输入。
        assert!(!items.iter().any(|item| item.label.contains("连接码")));
    }

    #[test]
    fn a_password_request_asks_for_the_pin_instead_of_one_click_approve() {
        let state = TrayState {
            signed_in: true,
            online: true,
            pending: Some(PendingRequest {
                session_id: "ses_2".into(),
                controller_name: "Bob".into(),
                policy: "password".into(),
            }),
            ..TrayState::default()
        };
        let items = menu(&state);
        let pin = items
            .iter()
            .find(|item| item.label.contains("连接码"))
            .expect("pin item");
        assert!(pin.enabled);
        // 有连接码时「同意」不该能一键点掉。
        let approve = items
            .iter()
            .find(|item| item.label == "同意")
            .expect("approve item");
        assert!(!approve.enabled);
    }

    #[test]
    fn pausing_is_disabled_before_sign_in() {
        let state = TrayState::default();
        let pause = menu(&state)
            .into_iter()
            .find(|item| item.label.contains("暂停"))
            .expect("pause item");
        assert!(!pause.enabled);
    }
}
