import { useEffect, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { devicesApi, pairingsApi, sessionsApi } from "../api/client";
import { ApiError, toApiError } from "../api/errors";
import {
  PLATFORM_LABEL,
  SESSION_MODE_LABEL,
  type SessionMode,
  type SessionPermissions,
} from "../api/types";
import { Icon } from "../components/Icon";
import { Modal } from "../components/Modal";
import { PermissionPicker } from "../components/PermissionPicker";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  InlineNote,
  KeyValue,
  SectionHeader,
  Skeleton,
  StatusDot,
  Switch,
  TextField,
  cx,
} from "../components/ui";
import { formatCountdown, formatFingerprint, formatRelative, formatTimestamp } from "../lib/format";
import { devicePolicyLabel, devicePolicyTone } from "../lib/device";
import { defaultPermissions } from "../lib/permissions";
import { useNow } from "../hooks/useNow";
import { useDevicesStore } from "../store/devices";
import { usePrefsStore } from "../store/prefs";
import { useToastStore } from "../store/toasts";

export function DeviceDetailPage(): JSX.Element {
  const { deviceId = "" } = useParams();
  const navigate = useNavigate();
  const now = useNow(1000);
  const devicesStatus = useDevicesStore((state) => state.status);
  const devicesError = useDevicesStore((state) => state.error);
  const devices = useDevicesStore((state) => state.items);
  const loadDevices = useDevicesStore((state) => state.load);
  const patchLocal = useDevicesStore((state) => state.patchLocal);
  const removeLocal = useDevicesStore((state) => state.remove);
  const clipboardDefault = usePrefsStore((state) => state.prefs.clipboardDefault);
  const push = useToastStore((state) => state.push);

  const device = devices.find((item) => item.id === deviceId);

  const [renaming, setRenaming] = useState(false);
  const [nameDraft, setNameDraft] = useState("");
  const [trustSaving, setTrustSaving] = useState(false);
  const [unbindOpen, setUnbindOpen] = useState(false);
  const [unbindPending, setUnbindPending] = useState(false);
  const [actionError, setActionError] = useState<ApiError | null>(null);

  const [mode, setMode] = useState<SessionMode>("control");
  const [permissions, setPermissions] = useState<SessionPermissions>({
    ...defaultPermissions("control"),
    clipboard: clipboardDefault,
  });
  const [reason, setReason] = useState("");
  const [connecting, setConnecting] = useState(false);

  const [pairing, setPairing] = useState<{ id: string; code: string; expiresAt: number } | null>(null);
  const [pairingCode, setPairingCode] = useState("");
  const [pairingBusy, setPairingBusy] = useState(false);
  const [pairingError, setPairingError] = useState<ApiError | null>(null);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    if (devicesStatus === "idle") void loadDevices();
  }, [devicesStatus, loadDevices]);

  useEffect(() => {
    setNameDraft(device?.name ?? "");
  }, [device?.name]);

  if (devicesStatus === "loading" && !device) {
    return (
      <div className="page">
        <Card>
          <Skeleton lines={5} />
        </Card>
      </div>
    );
  }

  if (!device) {
    if (devicesStatus === "error") {
      return (
        <div className="page">
          <ErrorState title="无法获取设备信息" error={devicesError} onRetry={() => void loadDevices()} />
        </div>
      );
    }
    return (
      <div className="page">
        <EmptyState
          icon="devices"
          title="设备不存在"
          description="该设备可能已被解绑，或不属于当前账号。"
          action={
            <Button variant="secondary" onClick={() => navigate("/")}>
              返回设备列表
            </Button>
          }
        />
      </div>
    );
  }

  const onTrustChange = async (trusted: boolean) => {
    setTrustSaving(true);
    setActionError(null);
    try {
      const updated = await devicesApi.update(device.id, { trusted });
      patchLocal(device.id, updated);
      push({ tone: "success", title: trusted ? "已标记为信任设备" : "已取消信任" , description: device.name });
    } catch (err) {
      const apiError = toApiError(err);
      setActionError(apiError);
      push({ tone: "error", title: "更新信任状态失败", description: `${apiError.userMessage}（${apiError.displayCode}）` });
    } finally {
      setTrustSaving(false);
    }
  };

  const onRename = async () => {
    const trimmed = nameDraft.trim();
    if (trimmed.length === 0 || trimmed === device.name) {
      setRenaming(false);
      return;
    }
    try {
      const updated = await devicesApi.update(device.id, { name: trimmed });
      patchLocal(device.id, updated);
      setRenaming(false);
      push({ tone: "success", title: "设备名称已更新" });
    } catch (err) {
      const apiError = toApiError(err);
      setActionError(apiError);
      push({ tone: "error", title: "重命名失败", description: `${apiError.userMessage}（${apiError.displayCode}）` });
    }
  };

  const onUnbind = async () => {
    setUnbindPending(true);
    setActionError(null);
    try {
      await devicesApi.remove(device.id);
      removeLocal(device.id);
      setUnbindOpen(false);
      push({ tone: "info", title: "设备已解绑", description: device.name });
      navigate("/");
    } catch (err) {
      setActionError(toApiError(err));
    } finally {
      setUnbindPending(false);
    }
  };

  const onConnect = async () => {
    setConnecting(true);
    setActionError(null);
    try {
      const session = await sessionsApi.create({
        target_device_id: device.id,
        mode,
        permissions,
        reason: reason.trim() || null,
      });
      push({ tone: "success", title: "连接请求已发送", description: device.name });
      navigate(`/sessions/${session.id}`);
    } catch (err) {
      setActionError(toApiError(err));
    } finally {
      setConnecting(false);
    }
  };

  const startPairing = async () => {
    setPairingBusy(true);
    setPairingError(null);
    try {
      const dto = await pairingsApi.start({ device_id: device.id });
      setPairing({ id: dto.id, code: dto.code, expiresAt: dto.expires_at });
      setPairingCode("");
    } catch (err) {
      setPairingError(toApiError(err));
    } finally {
      setPairingBusy(false);
    }
  };

  const confirmPairing = async () => {
    if (!pairing) return;
    if (!/^\d{6}$/.test(pairingCode)) {
      setPairingError(new ApiError({ kind: "http", status: 0, serverMessage: "请输入 6 位配对码" }));
      return;
    }
    setPairingBusy(true);
    setPairingError(null);
    try {
      await pairingsApi.confirm({ pairing_id: pairing.id, code: pairingCode });
      push({ tone: "success", title: "配对成功", description: device.name });
      setPairing(null);
      void loadDevices({ silent: true }).catch(() => undefined);
    } catch (err) {
      setPairingError(toApiError(err));
    } finally {
      setPairingBusy(false);
    }
  };

  const copyFingerprint = async () => {
    try {
      await navigator.clipboard.writeText(device.fingerprint);
      setCopied(true);
      setTimeout(() => setCopied(false), 1800);
    } catch {
      push({ tone: "error", title: "复制失败", description: "浏览器未授予剪贴板写入权限" });
    }
  };

  return (
    <div className="page">
      <div className="page__back">
        <Link to="/" className="back-link">
          <Icon name="arrow-left" size={16} /> 返回设备列表
        </Link>
      </div>

      <SectionHeader
        title={device.name}
        description={`${PLATFORM_LABEL[device.platform]} · v${device.app_version} · 最近在线 ${formatRelative(device.last_seen, now)}`}
        actions={
          <>
            <StatusDot online={device.online} />
            <Badge tone={devicePolicyTone(device.policy)}>{devicePolicyLabel(device.policy)}</Badge>
            {device.trusted ? <Badge tone="success">已信任</Badge> : <Badge tone="warning">未信任</Badge>}
          </>
        }
      />

      {actionError ? (
        <InlineNote tone="danger">
          {actionError.userMessage}（{actionError.displayCode}）
          {actionError.requestId ? <span className="mono"> · 请求 {actionError.requestId}</span> : null}
        </InlineNote>
      ) : null}

      <div className="grid grid--two">
        <Card>
          <SectionHeader title="设备信息" level={3} />
          <dl className="kv-list">
            <KeyValue label="设备 ID">
              <span className="mono">{device.id}</span>
            </KeyValue>
            <KeyValue label="设备码">
              <span className="mono">{device.device_code}</span>
            </KeyValue>
            <KeyValue label="虚拟 IP">
              <span className="mono">{device.virtual_ip || "—"}</span>
            </KeyValue>
            <KeyValue label="平台">{PLATFORM_LABEL[device.platform]}</KeyValue>
            <KeyValue label="应用版本">v{device.app_version}</KeyValue>
            <KeyValue label="系统版本">{device.capabilities.os_version || "—"}</KeyValue>
            <KeyValue label="架构">{device.capabilities.arch || "—"}</KeyValue>
            <KeyValue label="注册时间">{formatTimestamp(device.created_at)}</KeyValue>
            <KeyValue label="最近在线">{formatTimestamp(device.last_seen)}</KeyValue>
          </dl>
        </Card>

        <Card>
          <SectionHeader
            title="设备指纹"
            level={3}
            description="首次配对时与对端屏幕上的指纹逐组核对，防止中间人替换设备。"
          />
          <p className="fingerprint" aria-label={`设备指纹 ${formatFingerprint(device.fingerprint)}`}>
            {formatFingerprint(device.fingerprint)}
          </p>
          <div className="inline-actions">
            <Button variant="secondary" size="sm" onClick={() => void copyFingerprint()}>
              {copied ? "已复制" : "复制指纹"}
            </Button>
            <Button variant="ghost" size="sm" icon="link" onClick={() => void startPairing()} loading={pairingBusy && !pairing}>
              生成配对码
            </Button>
          </div>
          <div className="divider" />
          <Switch
            checked={device.trusted}
            onChange={(next) => void onTrustChange(next)}
            disabled={trustSaving}
            label="信任此设备"
            description="信任后，来自该设备的入站连接可跳过部分确认。"
          />
          <div className="divider" />
          {renaming ? (
            <div className="inline-form">
              <TextField
                label="设备名称"
                value={nameDraft}
                onChange={(event) => setNameDraft(event.target.value)}
                maxLength={60}
              />
              <Button size="sm" onClick={() => void onRename()}>
                保存
              </Button>
              <Button size="sm" variant="ghost" onClick={() => setRenaming(false)}>
                取消
              </Button>
            </div>
          ) : (
            <Button variant="ghost" size="sm" onClick={() => setRenaming(true)}>
              重命名设备
            </Button>
          )}
        </Card>
      </div>

      <Card>
        <SectionHeader
          title="能力"
          level={3}
          description="能力由设备注册时上报，控制台不推断未上报的项。"
        />
        <div className="chips">
          <Badge tone={device.capabilities.can_host ? "success" : "neutral"}>
            {device.capabilities.can_host ? "可作主机" : "不可作主机"}
          </Badge>
          <Badge tone={device.capabilities.can_control ? "success" : "neutral"}>
            {device.capabilities.can_control ? "可作控制端" : "不可作控制端"}
          </Badge>
          <Badge tone={device.capabilities.file_transfer ? "success" : "neutral"}>文件传输</Badge>
          <Badge tone={device.capabilities.clipboard_text ? "success" : "neutral"}>剪贴板文本</Badge>
          <Badge tone={device.capabilities.clipboard_image ? "success" : "neutral"}>剪贴板图像</Badge>
          <Badge tone={device.capabilities.audio_capture ? "success" : "neutral"}>音频采集</Badge>
          <Badge tone={device.capabilities.multiple_displays ? "success" : "neutral"}>多显示器</Badge>
          <Badge tone={device.capabilities.hardware_cursor ? "success" : "neutral"}>硬件光标</Badge>
        </div>
        <div className="capability-grid">
          <div>
            <h4 className="mini-title">编码器</h4>
            {device.capabilities.encoders.length === 0 ? (
              <p className="muted">未上报编码器</p>
            ) : (
              <ul className="plain-list">
                {device.capabilities.encoders.map((encoder) => (
                  <li key={`${encoder.codec}-${encoder.backend}`}>
                    <span className="mono">{encoder.codec}</span> · {encoder.backend}
                    {encoder.hardware ? " · 硬件" : " · 软件"} · 最高 {encoder.max_width}×{encoder.max_height}@
                    {encoder.max_fps}
                  </li>
                ))}
              </ul>
            )}
          </div>
          <div>
            <h4 className="mini-title">解码器 / 采集后端</h4>
            <p className="muted">
              解码器：{device.capabilities.decoders.length > 0 ? device.capabilities.decoders.join("、") : "未上报"}
            </p>
            <p className="muted">
              采集后端：
              {device.capabilities.capture_backends.length > 0
                ? device.capabilities.capture_backends.join("、")
                : "未上报"}
            </p>
          </div>
        </div>
      </Card>

      <Card>
        <SectionHeader
          title="发起连接"
          level={3}
          description="连接需要对方在主机上批准；键鼠控制可能额外要求 PIN。"
        />
        <div className="segmented" role="radiogroup" aria-label="会话模式">
          {(["control", "view", "files"] as SessionMode[]).map((item) => (
            <button
              key={item}
              type="button"
              role="radio"
              aria-checked={mode === item}
              className={`segmented__item${mode === item ? " is-active" : ""}`}
              onClick={() => {
                setMode(item);
                setPermissions({ ...defaultPermissions(item), clipboard: item === "control" ? clipboardDefault : false });
              }}
            >
              {SESSION_MODE_LABEL[item]}
            </button>
          ))}
        </div>
        <PermissionPicker value={permissions} mode={mode} onChange={setPermissions} />
        <TextField
          label="连接说明（可选）"
          value={reason}
          onChange={(event) => setReason(event.target.value)}
          maxLength={120}
          placeholder="会显示在对方的批准弹窗中"
        />
        <div className="inline-actions">
          <Button onClick={() => void onConnect()} loading={connecting} disabled={!device.online && mode !== "files"}>
            发起连接
          </Button>
          {!device.online ? (
            <span className="muted">设备离线：连接请求可能返回 ER-2002。</span>
          ) : null}
        </div>
      </Card>

      <Card className="danger-zone">
        <div>
          <h3 className="section-subtitle">危险操作</h3>
          <p className="muted">解绑后该设备将从账号移除，需要重新注册才能再次连接。</p>
        </div>
        <Button variant="danger" icon="trash" onClick={() => setUnbindOpen(true)}>
          解绑设备
        </Button>
      </Card>

      <Modal
        open={unbindOpen}
        onClose={() => setUnbindOpen(false)}
        title={`解绑 ${device.name}？`}
        description="此操作会删除设备记录与凭证关联，无法撤销。"
        footer={
          <>
            <Button variant="ghost" onClick={() => setUnbindOpen(false)}>
              取消
            </Button>
            <Button variant="danger" onClick={() => void onUnbind()} loading={unbindPending}>
              确认解绑
            </Button>
          </>
        }
      >
        {actionError ? (
          <InlineNote tone="danger">
            {actionError.userMessage}（{actionError.displayCode}）
          </InlineNote>
        ) : (
          <p className="muted">设备 ID：<span className="mono">{device.id}</span></p>
        )}
      </Modal>

      <Modal
        open={pairing !== null}
        onClose={() => setPairing(null)}
        title="设备配对"
        description="在另一台设备上输入配对码完成绑定；配对码一次性有效。"
        footer={
          <>
            <Button variant="ghost" onClick={() => setPairing(null)}>
              关闭
            </Button>
            <Button onClick={() => void confirmPairing()} loading={pairingBusy}>
              确认配对
            </Button>
          </>
        }
      >
        {pairing ? (
          <div className="pairing">
            <p className="pairing__code" aria-live="polite">
              {pairing.code}
            </p>
            <p className="muted">剩余有效期 {formatCountdown(pairing.expiresAt, now)}</p>
            <TextField
              label="输入的配对码"
              value={pairingCode}
              onChange={(event) => setPairingCode(event.target.value.replace(/\D/g, "").slice(0, 6))}
              inputMode="numeric"
              maxLength={6}
              placeholder="6 位数字"
            />
            {pairingError ? (
              <InlineNote tone="danger">
                {pairingError.userMessage}（{pairingError.displayCode}）
              </InlineNote>
            ) : null}
          </div>
        ) : null}
      </Modal>

      <div className={cx("sr-only")} aria-live="polite">
        {trustSaving ? "正在更新信任状态" : ""}
      </div>
    </div>
  );
}
