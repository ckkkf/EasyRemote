import { useEffect, useState } from "react";
import { useNavigate } from "react-router-dom";
import { authApi, devicesApi } from "../api/client";
import { ApiError, toApiError } from "../api/errors";
import { PLATFORM_LABEL } from "../api/types";
import { Icon } from "../components/Icon";
import { Modal } from "../components/Modal";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  InlineNote,
  KeyValue,
  SectionHeader,
  Skeleton,
  StatusDot,
  Switch,
  TextField,
} from "../components/ui";
import { formatFingerprint, formatTimestamp } from "../lib/format";
import { useAuthStore } from "../store/auth";
import { useDevicesStore } from "../store/devices";
import { useToastStore } from "../store/toasts";
import { useWebDeviceStore } from "../store/webDevice";
import { useWsStore } from "../store/ws";

function passwordProblem(password: string): string | undefined {
  if (password.length < 10) return "新密码至少 10 位";
  if (!/[A-Za-z]/.test(password) || !/\d/.test(password)) return "新密码需包含字母与数字";
  return undefined;
}

export function AccountPage(): JSX.Element {
  const navigate = useNavigate();
  const user = useAuthStore((state) => state.user);
  const logout = useAuthStore((state) => state.logout);
  const devices = useDevicesStore((state) => state.items);
  const devicesStatus = useDevicesStore((state) => state.status);
  const devicesError = useDevicesStore((state) => state.error);
  const loadDevices = useDevicesStore((state) => state.load);
  const patchLocal = useDevicesStore((state) => state.patchLocal);
  const webRecord = useWebDeviceStore((state) => state.record);
  const registerDevice = useWebDeviceStore((state) => state.register);
  const forgetDevice = useWebDeviceStore((state) => state.forget);
  const registering = useWebDeviceStore((state) => state.registering);
  const registerError = useWebDeviceStore((state) => state.error);
  const wsStatus = useWsStore((state) => state.status);
  const wsDetail = useWsStore((state) => state.detail);
  const connectWs = useWsStore((state) => state.connect);
  const disconnectWs = useWsStore((state) => state.disconnect);
  const push = useToastStore((state) => state.push);

  const [deviceName, setDeviceName] = useState("我的浏览器");
  const [forgetOpen, setForgetOpen] = useState(false);
  const [trustPending, setTrustPending] = useState<string | null>(null);

  const [currentPassword, setCurrentPassword] = useState("");
  const [newPassword, setNewPassword] = useState("");
  const [confirmPassword, setConfirmPassword] = useState("");
  const [passwordPending, setPasswordPending] = useState(false);
  const [passwordError, setPasswordError] = useState<ApiError | null>(null);
  const [passwordFieldError, setPasswordFieldError] = useState<string | null>(null);

  useEffect(() => {
    if (devicesStatus === "idle") void loadDevices();
  }, [devicesStatus, loadDevices]);

  const onTrustChange = async (id: string, trusted: boolean) => {
    setTrustPending(id);
    try {
      const updated = await devicesApi.update(id, { trusted });
      patchLocal(id, updated);
      push({ tone: "success", title: trusted ? "已信任该设备" : "已取消信任" });
    } catch (err) {
      const apiError = toApiError(err);
      push({ tone: "error", title: "更新失败", description: `${apiError.userMessage}（${apiError.displayCode}）` });
    } finally {
      setTrustPending(null);
    }
  };

  const onChangePassword = async (event: React.FormEvent) => {
    event.preventDefault();
    setPasswordError(null);
    const problem = passwordProblem(newPassword);
    if (problem) {
      setPasswordFieldError(problem);
      return;
    }
    if (newPassword !== confirmPassword) {
      setPasswordFieldError("两次输入的新密码不一致");
      return;
    }
    setPasswordFieldError(null);
    setPasswordPending(true);
    try {
      await authApi.changePassword({ current_password: currentPassword, new_password: newPassword });
      setCurrentPassword("");
      setNewPassword("");
      setConfirmPassword("");
      push({ tone: "success", title: "密码已更新" });
    } catch (err) {
      setPasswordError(toApiError(err));
    } finally {
      setPasswordPending(false);
    }
  };

  if (!user) {
    return (
      <div className="page">
        <Skeleton lines={4} />
      </div>
    );
  }

  return (
    <div className="page">
      <SectionHeader
        title="用户中心"
        description="账号资料、密码、本浏览器设备与信任管理。"
        actions={
          <Button
            variant="secondary"
            icon="logout"
            onClick={() => {
              void logout();
              navigate("/login", { replace: true });
            }}
          >
            退出登录
          </Button>
        }
      />

      <div className="grid grid--two">
        <Card>
          <SectionHeader title="资料" level={3} />
          <dl className="kv-list">
            <KeyValue label="显示名称">{user.display_name}</KeyValue>
            <KeyValue label="邮箱">{user.email}</KeyValue>
            <KeyValue label="用户 ID">
              <span className="mono">{user.id}</span>
            </KeyValue>
            <KeyValue label="注册时间">{formatTimestamp(user.created_at)}</KeyValue>
          </dl>
          <InlineNote tone="info">资料编辑接口尚未在 er-proto 中定义，暂不提供修改入口。</InlineNote>
        </Card>

        <Card>
          <SectionHeader title="修改密码" level={3} description="修改成功后当前会话仍有效，直到令牌过期。" />
          <form className="form" onSubmit={(event) => void onChangePassword(event)}>
            <TextField
              label="当前密码"
              type="password"
              autoComplete="current-password"
              value={currentPassword}
              onChange={(event) => setCurrentPassword(event.target.value)}
              required
            />
            <TextField
              label="新密码"
              type="password"
              autoComplete="new-password"
              value={newPassword}
              onChange={(event) => setNewPassword(event.target.value)}
              error={passwordFieldError}
              hint="至少 10 位，包含字母与数字（ER-1006）"
              required
            />
            <TextField
              label="确认新密码"
              type="password"
              autoComplete="new-password"
              value={confirmPassword}
              onChange={(event) => setConfirmPassword(event.target.value)}
              required
            />
            {passwordError ? (
              <InlineNote tone="danger">
                改密失败：{passwordError.userMessage}（{passwordError.displayCode}）。
                {passwordError.status === 404 || passwordError.erCode === "ER-9006"
                  ? " 服务端尚未提供改密接口（TODO(G30)）。"
                  : null}
              </InlineNote>
            ) : null}
            <Button type="submit" loading={passwordPending}>
              更新密码
            </Button>
          </form>
        </Card>
      </div>

      <Card>
        <SectionHeader
          title="本浏览器设备"
          level={3}
          description="注册后可接收 Presence 与待批准会话信令；浏览器不支持屏幕采集，仅能作为文件/剪贴板主机。"
          actions={
            webRecord ? <Badge tone="success">已注册</Badge> : <Badge tone="warning">未注册</Badge>
          }
        />

        {webRecord ? (
          <>
            <dl className="kv-list kv-list--two">
              <KeyValue label="设备名称">{webRecord.name}</KeyValue>
              <KeyValue label="设备 ID">
                <span className="mono">{webRecord.deviceId}</span>
              </KeyValue>
              <KeyValue label="指纹">
                <span className="mono">{formatFingerprint(webRecord.fingerprint)}</span>
              </KeyValue>
              <KeyValue label="注册时间">{formatTimestamp(webRecord.registeredAt)}</KeyValue>
              <KeyValue label="信令状态">
                {wsStatus === "open" ? "已连接" : wsStatus === "unregistered" ? "未连接" : wsStatus}
                {wsDetail ? <span className="muted"> · {wsDetail}</span> : null}
              </KeyValue>
            </dl>
            <div className="inline-actions">
              <Button
                variant="secondary"
                icon="link"
                onClick={() => connectWs(webRecord.deviceId, webRecord.deviceToken)}
                disabled={wsStatus === "open" || wsStatus === "connecting" || wsStatus === "handshaking"}
              >
                连接信令
              </Button>
              <Button variant="ghost" onClick={() => disconnectWs()} disabled={wsStatus === "closed"}>
                断开信令
              </Button>
              <Button variant="danger" onClick={() => setForgetOpen(true)}>
                移除本机设备
              </Button>
            </div>
          </>
        ) : (
          <>
            <div className="inline-form">
              <TextField
                label="设备名称"
                value={deviceName}
                onChange={(event) => setDeviceName(event.target.value)}
                maxLength={60}
                hint="注册会生成真实的 Ed25519 公钥并调用 POST /devices。"
              />
              <Button
                icon="plus"
                loading={registering}
                onClick={() => {
                  void registerDevice(deviceName).catch(() => undefined);
                }}
              >
                注册本浏览器
              </Button>
            </div>
            {registerError ? (
              <InlineNote tone="danger">
                {registerError.userMessage}
                {registerError.displayCode ? `（${registerError.displayCode}）` : ""}
              </InlineNote>
            ) : null}
          </>
        )}
      </Card>

      <Card>
        <SectionHeader
          title="设备信任管理"
          level={3}
          description="信任状态保存在服务端（PATCH /devices/{id}）。"
          actions={
            <Button variant="ghost" size="sm" icon="refresh" onClick={() => void loadDevices()}>
              刷新
            </Button>
          }
        />
        {devicesStatus === "loading" && devices.length === 0 ? <Skeleton lines={3} /> : null}
        {devicesStatus === "error" && devices.length === 0 ? (
          <InlineNote tone="warning">
            {devicesError?.userMessage ?? "无法获取设备列表"}（{devicesError?.displayCode ?? "LOCAL"}）
          </InlineNote>
        ) : null}
        {devicesStatus === "ready" && devices.length === 0 ? (
          <EmptyState icon="devices" title="暂无设备" description="注册设备后可在此管理信任状态。" />
        ) : null}
        <ul className="trust-list">
          {devices.map((device) => (
            <li key={device.id} className="trust-row">
              <span className="trust-row__glyph" aria-hidden="true">
                <Icon name={device.platform === "web" ? "link" : "monitor"} size={16} />
              </span>
              <div className="trust-row__body">
                <p className="trust-row__name">{device.name}</p>
                <p className="trust-row__meta">
                  {PLATFORM_LABEL[device.platform]} · v{device.app_version} · 指纹{" "}
                  <span className="mono">{formatFingerprint(device.fingerprint)}</span>
                </p>
              </div>
              <StatusDot online={device.online} />
              <Switch
                checked={device.trusted}
                onChange={(next) => void onTrustChange(device.id, next)}
                label={`信任 ${device.name}`}
                hideLabel
                disabled={trustPending === device.id}
              />
            </li>
          ))}
        </ul>
      </Card>

      <Modal
        open={forgetOpen}
        onClose={() => setForgetOpen(false)}
        title="移除本机设备？"
        description="将删除浏览器保存的设备凭证，并调用 DELETE /devices/{id}。移除后无法接收待批准请求。"
        footer={
          <>
            <Button variant="ghost" onClick={() => setForgetOpen(false)}>
              取消
            </Button>
            <Button
              variant="danger"
              onClick={() => {
                void forgetDevice();
                setForgetOpen(false);
                push({ tone: "info", title: "已移除本机设备凭证" });
              }}
            >
              确认移除
            </Button>
          </>
        }
      >
        <p className="muted">
          设备 ID：<span className="mono">{webRecord?.deviceId ?? "—"}</span>
        </p>
      </Modal>
    </div>
  );
}
