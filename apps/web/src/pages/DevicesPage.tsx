import { useEffect, useMemo, useState } from "react";
import { Link, useNavigate } from "react-router-dom";
import { sessionsApi } from "../api/client";
import { ApiError, toApiError } from "../api/errors";
import { PLATFORM_LABEL, SESSION_MODE_LABEL, type DeviceDto, type SessionMode, type SessionPermissions } from "../api/types";
import { devicePolicyLabel, devicePolicyTone, unattendedPendingLabel } from "../lib/device";
import { defaultPermissions } from "../lib/permissions";
import { useDevicesStore } from "../store/devices";
import { usePrefsStore } from "../store/prefs";
import { useToastStore } from "../store/toasts";
import { useWebDeviceStore } from "../store/webDevice";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  InlineNote,
  SectionHeader,
  Skeleton,
  StatusDot,
  TextField,
} from "../components/ui";
import { Icon } from "../components/Icon";
import { Modal } from "../components/Modal";
import { PermissionPicker } from "../components/PermissionPicker";
import { formatRelative, shortenId, shortFingerprint } from "../lib/format";

function DeviceCard({ device }: { device: DeviceDto }): JSX.Element {
  return (
    <Link className="device-card" to={`/devices/${device.id}`} aria-label={`查看设备 ${device.name}`}>
      <div className="device-card__top">
        <span className={`device-card__glyph device-card__glyph--${device.platform}`} aria-hidden="true">
          <Icon name="monitor" size={20} />
        </span>
        <StatusDot online={device.online} />
      </div>
      <div className="device-card__body">
        <h3 className="device-card__name">{device.name}</h3>
        <p className="device-card__meta">
          {PLATFORM_LABEL[device.platform]} · v{device.app_version}
        </p>
        <p className="device-card__meta">
          最近在线 {formatRelative(device.last_seen)}
        </p>
        <p className="device-card__meta mono">
          设备码 {device.device_code}
        </p>
      </div>
      <div className="device-card__footer">
        <span className="mono">指纹 {shortFingerprint(device.fingerprint)}…</span>
        {unattendedPendingLabel(device) ? (
          <Badge tone="warning">{unattendedPendingLabel(device)!}</Badge>
        ) : (
          <Badge tone={devicePolicyTone(device.policy)}>{devicePolicyLabel(device.policy)}</Badge>
        )}
        {device.trusted ? <Badge tone="success">已信任</Badge> : <Badge tone="warning">未信任</Badge>}
      </div>
    </Link>
  );
}

export function DevicesPage(): JSX.Element {
  const navigate = useNavigate();
  const status = useDevicesStore((state) => state.status);
  const devices = useDevicesStore((state) => state.items);
  const error = useDevicesStore((state) => state.error);
  const load = useDevicesStore((state) => state.load);
  const webDevice = useWebDeviceStore((state) => state.record);
  const clipboardDefault = usePrefsStore((state) => state.prefs.clipboardDefault);
  const push = useToastStore((state) => state.push);

  const [filter, setFilter] = useState("");
  const [connectOpen, setConnectOpen] = useState(false);
  const [target, setTarget] = useState<string>("");
  const [mode, setMode] = useState<SessionMode>("control");
  const [permissions, setPermissions] = useState<SessionPermissions>(() => ({
    ...defaultPermissions("control"),
    clipboard: clipboardDefault,
  }));
  const [reason, setReason] = useState("");
  const [creating, setCreating] = useState(false);
  const [createError, setCreateError] = useState<ApiError | null>(null);

  useEffect(() => {
    void load();
    const timer = setInterval(() => {
      if (document.visibilityState === "visible") void load({ silent: true }).catch(() => undefined);
    }, 15000);
    return () => clearInterval(timer);
  }, [load]);

  useEffect(() => {
    setPermissions((current) => ({ ...current, clipboard: clipboardDefault }));
  }, [clipboardDefault]);

  const visible = useMemo(() => {
    const needle = filter.trim().toLowerCase();
    if (!needle) return devices;
    return devices.filter(
      (device) =>
        device.name.toLowerCase().includes(needle) ||
        PLATFORM_LABEL[device.platform].toLowerCase().includes(needle),
    );
  }, [devices, filter]);

  const onlineCount = devices.filter((device) => device.online).length;

  const openConnect = (deviceId?: string) => {
    const initial = deviceId ?? devices.find((device) => device.online)?.id ?? devices[0]?.id ?? "";
    setTarget(initial);
    setMode("control");
    setPermissions({ ...defaultPermissions("control"), clipboard: clipboardDefault });
    setReason("");
    setCreateError(null);
    setConnectOpen(true);
  };

  const onModeChange = (next: SessionMode) => {
    setMode(next);
    setPermissions({ ...defaultPermissions(next), clipboard: next === "control" ? clipboardDefault : false });
  };

  const createSession = async () => {
    if (!target) {
      setCreateError(new ApiError({ kind: "http", status: 0, serverMessage: "请选择目标设备" }));
      return;
    }
    setCreating(true);
    setCreateError(null);
    try {
      const session = await sessionsApi.create({
        target_device_id: target,
        mode,
        permissions,
        reason: reason.trim() || null,
      });
      push({ tone: "success", title: "连接请求已发送", description: "等待对方批准" });
      setConnectOpen(false);
      navigate(`/sessions/${session.id}`);
    } catch (err) {
      setCreateError(toApiError(err));
    } finally {
      setCreating(false);
    }
  };

  return (
    <div className="page">
      <SectionHeader
        title="我的设备"
        description={
          devices.length > 0
            ? `共 ${devices.length} 台设备，${onlineCount} 台在线。状态每 15 秒轮询一次。`
            : "登录账号下的设备会显示在这里。"
        }
        actions={
          <>
            <Button variant="secondary" icon="refresh" onClick={() => void load()} loading={status === "loading"}>
              刷新
            </Button>
            <Button icon="link" onClick={() => openConnect()} disabled={devices.length === 0}>
              快速连接
            </Button>
          </>
        }
      />

      {!webDevice ? (
        <InlineNote tone="info">
          当前浏览器尚未注册为设备，因此收不到待批准请求。前往
          <button type="button" className="link-button" onClick={() => navigate("/account")}>
            用户中心
          </button>
          注册本机设备。
        </InlineNote>
      ) : null}

      <div className="toolbar">
        <TextField
          label="搜索设备"
          id="device-filter"
          placeholder="按名称或平台筛选"
          value={filter}
          onChange={(event) => setFilter(event.target.value)}
          className="toolbar__search"
        />
      </div>

      {status === "loading" && devices.length === 0 ? (
        <div className="grid grid--devices" aria-busy="true">
          {[0, 1, 2].map((index) => (
            <Card key={index} className="device-card">
              <Skeleton lines={4} />
            </Card>
          ))}
        </div>
      ) : null}

      {status === "error" && devices.length === 0 ? (
        <ErrorState
          title="无法获取设备列表"
          error={error}
          onRetry={() => void load()}
        />
      ) : null}

      {status === "ready" && devices.length === 0 ? (
        <EmptyState
          icon="devices"
          title="还没有已注册的设备"
          description="在桌面端或移动端登录同一账号并完成设备注册，即可在这里发起连接。"
          action={
            <Button variant="secondary" onClick={() => navigate("/account")}>
              注册本浏览器设备
            </Button>
          }
        />
      ) : null}

      {devices.length > 0 && visible.length === 0 ? (
        <EmptyState icon="spark" title="没有匹配的设备" description="尝试换一个关键词，或清空搜索条件。" />
      ) : null}

      {visible.length > 0 ? (
        <div className="grid grid--devices">
          {visible.map((device) => (
            <DeviceCard key={device.id} device={device} />
          ))}
        </div>
      ) : null}

      <Card className="quick-connect">
        <div>
          <h2 className="section-subtitle">快速连接</h2>
          <p className="muted">
            连接前可选择会话模式与权限。每次连接都需要对方在主机上批准，PIN 由对方提供。
          </p>
        </div>
        <div className="quick-connect__actions">
          <Button variant="secondary" onClick={() => openConnect()} disabled={devices.length === 0}>
            选择设备并连接
          </Button>
        </div>
      </Card>

      <Modal
        open={connectOpen}
        onClose={() => setConnectOpen(false)}
        title="发起远程连接"
        description="连接请求会通过控制面送达目标设备，由对方决定是否批准。"
        size="lg"
        footer={
          <>
            <Button variant="ghost" onClick={() => setConnectOpen(false)}>
              取消
            </Button>
            <Button onClick={() => void createSession()} loading={creating}>
              发送请求
            </Button>
          </>
        }
      >
        <div className="connect-form">
          <label className="field">
            <span className="field__label">目标设备</span>
            <select
              className="input select"
              value={target}
              onChange={(event) => setTarget(event.target.value)}
            >
              {devices.map((device) => (
                <option key={device.id} value={device.id}>
                  {device.name} · {PLATFORM_LABEL[device.platform]} · {device.online ? "在线" : "离线"}
                </option>
              ))}
            </select>
          </label>

          <div className="segmented" role="radiogroup" aria-label="会话模式">
            {(["control", "view", "files"] as SessionMode[]).map((item) => (
              <button
                key={item}
                type="button"
                role="radio"
                aria-checked={mode === item}
                className={`segmented__item${mode === item ? " is-active" : ""}`}
                onClick={() => onModeChange(item)}
              >
                {SESSION_MODE_LABEL[item]}
              </button>
            ))}
          </div>

          <PermissionPicker value={permissions} mode={mode} onChange={setPermissions} />

          <TextField
            label="连接说明（可选）"
            hint="会显示在对方的批准弹窗中。"
            value={reason}
            onChange={(event) => setReason(event.target.value)}
            maxLength={120}
            placeholder={`例如：需要处理 ${shortenId(target || "目标设备")} 上的报表`}
          />

          {createError ? (
            <InlineNote tone="danger">
              {createError.userMessage}（{createError.displayCode}）
            </InlineNote>
          ) : null}
        </div>
      </Modal>
    </div>
  );
}
