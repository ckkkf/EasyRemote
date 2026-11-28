import { useEffect, useMemo, useState } from "react";
import { sessionsApi } from "../api/client";
import { ApiError, toApiError } from "../api/errors";
import { SESSION_MODE_LABEL } from "../api/types";
import { describePermissions } from "../lib/permissions";
import { formatCountdown, formatFingerprint } from "../lib/format";
import { useNow } from "../hooks/useNow";
import { useToastStore } from "../store/toasts";
import { useWsStore } from "../store/ws";
import { Modal } from "./Modal";
import { Button, InlineNote, TextField } from "./ui";

/**
 * Host-side approval dialog. Shown for every SignalServerToClient::IncomingSession
 * received on the signalling socket, including the PIN challenge path.
 */
export function HostApprovalModal(): JSX.Element | null {
  const incoming = useWsStore((state) => state.incoming);
  const removeIncoming = useWsStore((state) => state.removeIncoming);
  const session = incoming[0];
  const now = useNow(1000);
  const [pin, setPin] = useState("");
  const [reason, setReason] = useState("对方拒绝了连接请求");
  const [pending, setPending] = useState<"approve" | "deny" | null>(null);
  const [error, setError] = useState<ApiError | null>(null);
  const push = useToastStore((state) => state.push);

  useEffect(() => {
    setPin("");
    setError(null);
    setPending(null);
  }, [session?.id]);

  const permissions = useMemo(
    () => (session ? describePermissions(session.permissions) : []),
    [session],
  );

  if (!session) return null;

  const expired = session.expires_at > 0 && session.expires_at < now;

  const approve = async () => {
    setPending("approve");
    setError(null);
    try {
      await sessionsApi.approve(session.id, { pin: pin.trim() === "" ? null : pin.trim() });
      push({ tone: "success", title: "已批准连接请求", description: session.controller_name });
      removeIncoming(session.id);
    } catch (err) {
      setError(toApiError(err));
    } finally {
      setPending(null);
    }
  };

  const deny = async () => {
    setPending("deny");
    setError(null);
    try {
      await sessionsApi.deny(session.id, { reason: reason.trim() || "用户拒绝" });
      push({ tone: "info", title: "已拒绝连接请求", description: session.controller_name });
      removeIncoming(session.id);
    } catch (err) {
      setError(toApiError(err));
    } finally {
      setPending(null);
    }
  };

  return (
    <Modal
      open
      dismissible={false}
      size="md"
      title="收到远程连接请求"
      description="批准前请确认请求来源。批准后主机将按所选权限共享内容。"
      footer={
        <>
          <Button variant="ghost" onClick={() => void deny()} loading={pending === "deny"} disabled={pending !== null}>
            拒绝
          </Button>
          <Button onClick={() => void approve()} loading={pending === "approve"} disabled={pending !== null || expired}>
            批准连接
          </Button>
        </>
      }
    >
      <div className="approval">
        <div className="approval__identity">
          <span className="approval__avatar" aria-hidden="true">
            {session.controller_name.slice(0, 1).toUpperCase()}
          </span>
          <div>
            <p className="approval__name">{session.controller_name}</p>
            <p className="approval__meta">
              控制器设备 {formatFingerprint(session.controller_device_id.slice(0, 16))} · 请求于{" "}
              {new Date(session.created_at).toLocaleTimeString("zh-CN", { hour12: false })}
            </p>
          </div>
        </div>

        <dl className="approval__grid">
          <div>
            <dt>会话模式</dt>
            <dd>{SESSION_MODE_LABEL[session.mode]}</dd>
          </div>
          <div>
            <dt>请求权限</dt>
            <dd>{permissions.length > 0 ? permissions.join(" · ") : "无权限"}</dd>
          </div>
          <div>
            <dt>剩余有效期</dt>
            <dd>{formatCountdown(session.expires_at, now)}</dd>
          </div>
          <div>
            <dt>会话 ID</dt>
            <dd className="mono">{session.id}</dd>
          </div>
        </dl>

        <TextField
          label="PIN（可选）"
          hint="若本机策略要求 PIN，请向控制端索取；没有 PIN 时留空。"
          value={pin}
          onChange={(event) => setPin(event.target.value.replace(/\D/g, "").slice(0, 12))}
          inputMode="numeric"
          autoComplete="one-time-code"
          placeholder="例如 483920"
        />

        <TextField
          label="拒绝原因（仅在拒绝时使用）"
          value={reason}
          onChange={(event) => setReason(event.target.value)}
          maxLength={120}
        />

        {expired ? <InlineNote tone="danger">该请求已过期，无法批准。</InlineNote> : null}
        {error ? (
          <InlineNote tone="danger">
            {error.userMessage}（{error.displayCode}）
            {error.requestId ? <span className="mono"> · 请求 {error.requestId}</span> : null}
          </InlineNote>
        ) : null}
        <InlineNote tone="info">
          浏览器主机不采集屏幕：批准后仅能使用文件与剪贴板协作。屏幕共享需由桌面端主机接受。
        </InlineNote>
      </div>
    </Modal>
  );
}
