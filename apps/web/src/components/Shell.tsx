import { NavLink, Outlet, useLocation, useNavigate } from "react-router-dom";
import { useEffect, useState } from "react";
import { Icon, type IconName } from "./Icon";
import { useT } from "../i18n";
import type { MessageKey } from "../i18n/zh-CN";
import { ServiceBanner } from "./ServiceBanner";
import { Toaster } from "./Toaster";
import { HostApprovalModal } from "./HostApprovalModal";
import { useAuthStore } from "../store/auth";
import { useHealthStore } from "../store/health";
import { usePrefsStore } from "../store/prefs";
import { useWebDeviceStore } from "../store/webDevice";
import { useWsStore } from "../store/ws";
import { APP_VERSION, PROTOCOL_VERSION } from "../lib/constants";
import { cx } from "./ui";

interface NavItem {
  to: string;
  /** 文案键（G33）：导航项的文字走 i18n，不写死中文。 */
  labelKey: MessageKey;
  icon: IconName;
  end?: boolean;
}

const NAV: NavItem[] = [
  { to: "/", labelKey: "nav.devices", icon: "devices", end: true },
  { to: "/history", labelKey: "nav.history", icon: "history" },
  { to: "/diagnostics", labelKey: "nav.diagnostics", icon: "activity" },
  { to: "/clipboard", labelKey: "nav.clipboard", icon: "clipboard" },
  { to: "/settings", labelKey: "nav.settings", icon: "settings" },
  { to: "/account", labelKey: "nav.account", icon: "user" },
];

function pageTitle(pathname: string): string {
  if (pathname.startsWith("/devices/")) return "设备详情";
  if (pathname.startsWith("/sessions/") && pathname.endsWith("/files")) return "文件传输";
  if (pathname.startsWith("/sessions/")) return "远程会话";
  if (pathname.startsWith("/history")) return "连接历史";
  if (pathname.startsWith("/diagnostics")) return "网络诊断";
  if (pathname.startsWith("/clipboard")) return "剪贴板";
  if (pathname.startsWith("/settings")) return "设置";
  if (pathname.startsWith("/account")) return "用户中心";
  return "设备";
}

function HealthPill(): JSX.Element {
  const status = useHealthStore((state) => state.status);
  const label =
    status === "ok"
      ? "服务正常"
      : status === "degraded"
        ? "服务降级"
        : status === "unreachable"
          ? "服务不可用"
          : status === "checking"
            ? "检测中"
            : "未检测";
  return (
    <span className={cx("pill", `pill--${status}`)} title="控制面健康状态（GET /api/v1/healthz）">
      <span className="pill__dot" aria-hidden="true" />
      {label}
    </span>
  );
}

function SignalPill(): JSX.Element {
  const record = useWebDeviceStore((state) => state.record);
  const status = useWsStore((state) => state.status);
  const label = !record
    ? "信号通道未注册"
    : status === "open"
      ? "信号已连接"
      : status === "reconnecting" || status === "connecting" || status === "handshaking"
        ? "信号连接中"
        : "信号已断开";
  return (
    <span className={cx("pill", status === "open" ? "pill--ok" : "pill--muted")} title="WebSocket /api/v1/ws">
      <span className="pill__dot" aria-hidden="true" />
      {label}
    </span>
  );
}

export function Shell(): JSX.Element {
  const { t } = useT();
  const user = useAuthStore((state) => state.user);
  const theme = usePrefsStore((state) => state.prefs.theme);
  const toggleTheme = usePrefsStore((state) => state.toggleTheme);
  const location = useLocation();
  const navigate = useNavigate();
  const [menuOpen, setMenuOpen] = useState(false);

  useEffect(() => {
    setMenuOpen(false);
  }, [location.pathname]);

  const initials = (user?.display_name || user?.email || "ER").slice(0, 2).toUpperCase();

  return (
    <div className="shell">
      <a className="skip-link" href="#main-content">
        跳到主要内容
      </a>

      <aside className="sidebar">
        <div className="brand">
          <span className="brand__mark" aria-hidden="true">
            <Icon name="link" size={18} />
          </span>
          <span className="brand__text">
            <strong>EasyRemote</strong>
            <small>Web Console</small>
          </span>
        </div>

        <nav className="nav" aria-label="主导航">
          {NAV.map((item) => (
            <NavLink
              key={item.to}
              to={item.to}
              end={item.end}
              className={({ isActive }) => cx("nav__item", isActive && "is-active")}
            >
              <Icon name={item.icon} size={18} />
              <span>{t(item.labelKey)}</span>
            </NavLink>
          ))}
        </nav>

        <div className="sidebar__footer">
          <span>v{APP_VERSION}</span>
          <span aria-hidden="true">·</span>
          <span>协议 v{PROTOCOL_VERSION}</span>
        </div>
      </aside>

      <div className="workspace">
        <header className="topbar">
          <div className="topbar__title">
            <span className="topbar__eyebrow">EasyRemote</span>
            <h1>{pageTitle(location.pathname)}</h1>
          </div>
          <div className="topbar__tools">
            <HealthPill />
            <SignalPill />
            <button
              type="button"
              className="icon-button"
              onClick={toggleTheme}
              aria-label={theme === "dark" ? "切换到浅色主题" : "切换到深色主题"}
              title={theme === "dark" ? "浅色主题" : "深色主题"}
            >
              <Icon name={theme === "dark" ? "sun" : "moon"} size={18} />
            </button>
            <div className="user-chip-wrap">
              <button
                type="button"
                className="user-chip"
                aria-expanded={menuOpen}
                aria-haspopup="menu"
                onClick={() => setMenuOpen((open) => !open)}
              >
                <span className="user-chip__avatar" aria-hidden="true">
                  {initials}
                </span>
                <span className="user-chip__name">{user?.display_name ?? "未登录"}</span>
              </button>
              {menuOpen ? (
                <div className="menu" role="menu">
                  <button
                    type="button"
                    role="menuitem"
                    className="menu__item"
                    onClick={() => navigate("/account")}
                  >
                    <Icon name="user" size={16} /> 个人资料
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    className="menu__item"
                    onClick={() => navigate("/settings")}
                  >
                    <Icon name="settings" size={16} /> 偏好设置
                  </button>
                  <button
                    type="button"
                    role="menuitem"
                    className="menu__item menu__item--danger"
                    onClick={() => {
                      void useAuthStore.getState().logout();
                      navigate("/login", { replace: true });
                    }}
                  >
                    <Icon name="logout" size={16} /> 退出登录
                  </button>
                </div>
              ) : null}
            </div>
          </div>
        </header>

        <ServiceBanner />

        <main id="main-content" className="content" tabIndex={-1}>
          <Outlet />
        </main>
      </div>

      <Toaster />
      <HostApprovalModal />
    </div>
  );
}
