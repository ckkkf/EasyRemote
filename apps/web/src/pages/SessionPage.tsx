import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import { Link, useNavigate, useParams } from "react-router-dom";
import { sessionsApi } from "../api/client";
import { ApiError, toApiError } from "../api/errors";
import {
  isTerminalSessionState,
  SESSION_MODE_LABEL,
  type RelayAllocation,
  type SessionDto,
  type SessionState,
} from "../api/types";
import { subscribeSignals } from "../store/ws";
import { useWsStore } from "../store/ws";
import { useWebDeviceStore } from "../store/webDevice";
import { useToastStore } from "../store/toasts";
import { useNow } from "../hooks/useNow";
import {
  connectedDuration,
  initialSessionState,
  isTerminalPhase,
  pathHintLabel,
  pathKindLabel,
  pathKindTone,
  sessionPhaseLabel,
  sessionReducer,
} from "../lib/sessionMachine";
import { describePermissions } from "../lib/permissions";
import {
  DASH,
  formatBitrate,
  formatCountdown,
  formatDuration,
  formatPercent,
  formatRtt,
  formatTimestamp,
  shortenId,
} from "../lib/format";
import {
  Badge,
  Button,
  Card,
  ErrorState,
  InlineNote,
  KeyValue,
  SectionHeader,
  Skeleton,
  TextField,
  cx,
} from "../components/ui";
import { SessionPhaseStepper } from "../components/SessionPhaseStepper";
import { Icon } from "../components/Icon";

interface LogEntry {
  at: number;
  text: string;
}

const STATE_LABEL: Record<SessionState, string> = {
  pending: "等待批准",
  approved: "已批准",
  active: "进行中",
  ended: "已结束",
  rejected: "已拒绝",
  expired: "已过期",
};

function phaseTone(phase: ReturnType<typeof sessionReducer>["phase"]): "accent" | "success" | "warning" | "danger" | "neutral" {
  switch (phase) {
    case "connected":
      return "success";
    case "awaiting_approval":
    case "connecting":
      return "warning";
    case "requesting":
      return "accent";
    case "rejected":
    case "failed":
      return "danger";
    default:
      return "neutral";
  }
}

function MetricTile({
  label,
  value,
  note,
}: {
  label: string;
  value: string;
  note?: string;
}): JSX.Element {
  return (
    <div className="metric">
      <span className="metric__label">{label}</span>
      <span className={cx("metric__value", value === DASH && "is-empty")}>{value}</span>
      {note ? <span className="metric__note">{note}</span> : null}
    </div>
  );
}

export function SessionPage(): JSX.Element {
  const { sessionId = "" } = useParams();
  const navigate = useNavigate();
  const now = useNow(1000);
  const webDevice = useWebDeviceStore((state) => state.record);
  const push = useToastStore((state) => state.push);
  const latency = useWsStore((state) => state.latency);
  const loss = useWsStore((state) => state.loss);
  const wsStatus = useWsStore((state) => state.status);

  const [machine, dispatch] = useReducer(sessionReducer, undefined, () => initialSessionState());
  const [session, setSession] = useState<SessionDto | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<ApiError | null>(null);
  const [actionError, setActionError] = useState<ApiError | null>(null);
  const [ending, setEnding] = useState(false);
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [pin, setPin] = useState("");
  const [approving, setApproving] = useState<"approve" | "deny" | null>(null);

  const terminalRef = useRef(false);
  terminalRef.current = session ? isTerminalSessionState(session.state) : false;

  const appendLog = useCallback((text: string) => {
    setLogs((current) => [{ at: Date.now(), text }, ...current].slice(0, 40));
  }, []);

  useEffect(() => {
    dispatch({ type: "reset" });
    dispatch({ type: "request", sessionId });
    setSession(null);
    setLoadError(null);
    setLoading(true);
    setLogs([]);
  }, [sessionId]);

  const refresh = useCallback(
    async (silent: boolean) => {
      if (!sessionId) return;
      try {
        const dto = await sessionsApi.get(sessionId);
        setSession(dto);
        dispatch({
          type: "state",
          sessionId,
          state: dto.state,
          permissions: dto.permissions,
          relay: dto.relay ?? null,
        });
        setLoadError(null);
      } catch (err) {
        const apiError = toApiError(err);
        setLoadError(apiError);
        if (apiError.status === 404) {
          dispatch({ type: "failure", message: apiError.userMessage, code: apiError.displayCode });
          terminalRef.current = true;
        } else if (!silent) {
          appendLog(`状态刷新失败：${apiError.userMessage}（${apiError.displayCode}）`);
        }
      } finally {
        setLoading(false);
      }
    },
    [sessionId, appendLog],
  );

  useEffect(() => {
    void refresh(false);
    const timer = setInterval(() => {
      if (!terminalRef.current) void refresh(true);
    }, 3000);
    return () => clearInterval(timer);
  }, [refresh]);

  useEffect(() => {
    if (!sessionId) return;
    const unsubscribe = subscribeSignals((event) => {
      if (event.type === "session_state" && event.session_id === sessionId) {
        dispatch({
          type: "state",
          sessionId,
          state: event.state,
          permissions: event.permissions,
        });
        appendLog(`信令：会话状态 → ${STATE_LABEL[event.state]}`);
        setSession((current) =>
          current
            ? { ...current, state: event.state, permissions: event.permissions }
            : current,
        );
      } else if (event.type === "candidates" && event.session_id === sessionId) {
        dispatch({ type: "peer_candidates", sessionId, candidates: event.candidates });
        appendLog(`信令：收到 ${event.candidates.length} 个对端候选（generation ${event.generation}）`);
      } else if (event.type === "relay" && event.session_id === sessionId) {
        dispatch({ type: "relay", sessionId, relay: event.relay });
        setSession((current) => (current ? { ...current, relay: event.relay } : current));
        appendLog(`信令：中继已分配 ${event.relay.endpoint}`);
      }
    });
    return unsubscribe;
  }, [sessionId, appendLog]);

  const onEnd = async () => {
    setEnding(true);
    setActionError(null);
    try {
      await sessionsApi.end(sessionId, "控制端结束会话");
      dispatch({ type: "disconnect", reason: "已由本机结束" });
      setSession((current) => (current ? { ...current, state: "ended" } : current));
      appendLog("本机结束会话");
      push({ tone: "info", title: "会话已结束" });
    } catch (err) {
      const apiError = toApiError(err);
      setActionError(apiError);
      push({ tone: "error", title: "结束会话失败", description: `${apiError.userMessage}（${apiError.displayCode}）` });
    } finally {
      setEnding(false);
    }
  };

  const isHost = Boolean(webDevice && session && session.host_device_id === webDevice.deviceId);
  const awaitingHostApproval = Boolean(isHost && session?.state === "pending" && !isTerminalPhase(machine.phase));

  const respond = async (decision: "approve" | "deny") => {
    if (!session) return;
    setApproving(decision);
    setActionError(null);
    try {
      if (decision === "approve") {
        const updated = await sessionsApi.approve(session.id, { pin: pin.trim() || null });
        setSession(updated);
        dispatch({ type: "state", sessionId, state: updated.state, permissions: updated.permissions });
        push({ tone: "success", title: "已批准连接请求" });
      } else {
        const updated = await sessionsApi.deny(session.id, { reason: "主机拒绝" });
        setSession(updated);
        dispatch({ type: "state", sessionId, state: updated.state, permissions: updated.permissions });
        push({ tone: "info", title: "已拒绝连接请求" });
      }
    } catch (err) {
      setActionError(toApiError(err));
    } finally {
      setApproving(null);
    }
  };

  const relay: RelayAllocation | null = session?.relay ?? machine.relay;
  const latest = latency.length > 0 ? latency[latency.length - 1] : null;
  const connectedMs = connectedDuration(machine, now);
  const transport = relay
    ? "中继"
    : machine.pathHint === "direct_candidates"
      ? "直连（候选已交换）"
      : DASH;

  if (loading && !session) {
    return (
      <div className="page">
        <Card>
          <Skeleton lines={6} />
        </Card>
      </div>
    );
  }

  if (!session) {
    return (
      <div className="page">
        <ErrorState title="无法加载会话" error={loadError} onRetry={() => void refresh(false)} />
        <Button variant="secondary" onClick={() => navigate("/")}>
          返回设备列表
        </Button>
      </div>
    );
  }

  const permissions = describePermissions(session.permissions);

  return (
    <div className="page">
      <div className="page__back">
        <Link to="/" className="back-link">
          <Icon name="arrow-left" size={16} /> 返回设备列表
        </Link>
      </div>

      <SectionHeader
        title={`会话 ${shortenId(session.id)}`}
        description={`${SESSION_MODE_LABEL[session.mode]} · 创建于 ${formatTimestamp(session.created_at)}`}
        actions={
          <>
            <Badge tone={phaseTone(machine.phase)}>{sessionPhaseLabel(machine.phase)}</Badge>
            <Badge tone="neutral">REST：{STATE_LABEL[session.state]}</Badge>
            {pathKindLabel(session.path_kind) ? (
              <Badge tone={pathKindTone(session.path_kind) ?? "neutral"}>
                {pathKindLabel(session.path_kind)}
              </Badge>
            ) : null}
            {connectedMs !== null ? <Badge tone="success">已连接 {formatDuration(connectedMs)}</Badge> : null}
          </>
        }
      />

      {/* 网页端没有解码器（G40）：服务端能把帧发过来，但浏览器这边没实现 WebCodecs 上屏。
          不写这一句的话，用户看到「已连接」却没有画面，会以为是自己网络的问题。 */}
      <InlineNote tone="info">
        网页端目前**只做会话管理**：可以建会话、批准/拒绝、看连接状态与候选，
        但**不显示画面、也不转发键鼠**。要看画面请用桌面或手机客户端。
      </InlineNote>

      {loadError ? (
        <InlineNote tone="warning">
          状态刷新失败：{loadError.userMessage}（{loadError.displayCode}）。界面显示最后一次成功获取的状态。
        </InlineNote>
      ) : null}

      <Card>
        <SectionHeader
          title="连接状态"
          level={3}
          description="状态来自 REST 轮询与 WebSocket 信令（SignalServerToClient）。"
        />
        <SessionPhaseStepper phase={machine.phase} />
        {machine.phase === "awaiting_approval" ? (
          <InlineNote tone="info">请求已送达主机，等待对方在 EasyRemote 主机应用中批准。</InlineNote>
        ) : null}
        {machine.phase === "rejected" ? (
          <InlineNote tone="danger">对方拒绝了本次连接请求。</InlineNote>
        ) : null}
        {machine.phase === "failed" && machine.failure ? (
          <InlineNote tone="danger">
            {machine.failure.message}
            {machine.failure.code ? `（${machine.failure.code}）` : null}
          </InlineNote>
        ) : null}
        {machine.phase === "disconnected" ? (
          <InlineNote tone="info">{machine.endReason ?? "会话已结束"}；有效期至 {formatTimestamp(session.expires_at)}。</InlineNote>
        ) : null}
      </Card>

      {awaitingHostApproval ? (
        <Card className="approval-inline">
          <SectionHeader
            title="本机收到连接请求"
            level={3}
            description="批准后本机将按请求的权限共享内容；若策略要求 PIN，请要求控制端提供。"
          />
          <div className="approval__grid">
            <div>
              <dt>控制端</dt>
              <dd>{session.controller_name}</dd>
            </div>
            <div>
              <dt>权限</dt>
              <dd>{permissions.length > 0 ? permissions.join(" · ") : "无权限"}</dd>
            </div>
            <div>
              <dt>有效期</dt>
              <dd>{formatCountdown(session.expires_at, now)}</dd>
            </div>
          </div>
          <TextField
            label="PIN（若要求）"
            value={pin}
            onChange={(event) => setPin(event.target.value.replace(/\D/g, "").slice(0, 12))}
            inputMode="numeric"
          />
          <div className="inline-actions">
            <Button variant="ghost" onClick={() => void respond("deny")} loading={approving === "deny"}>
              拒绝
            </Button>
            <Button onClick={() => void respond("approve")} loading={approving === "approve"}>
              批准连接
            </Button>
          </div>
        </Card>
      ) : null}

      <div className="grid grid--two">
        <Card>
          <SectionHeader title="会话信息" level={3} />
          <dl className="kv-list">
            <KeyValue label="会话 ID">
              <span className="mono">{session.id}</span>
            </KeyValue>
            <KeyValue label="主机设备">
              <span className="mono">{session.host_device_id}</span>
            </KeyValue>
            <KeyValue label="控制设备">
              <span className="mono">{session.controller_device_id}</span>
            </KeyValue>
            <KeyValue label="控制端名称">{session.controller_name}</KeyValue>
            <KeyValue label="模式">{SESSION_MODE_LABEL[session.mode]}</KeyValue>
            <KeyValue label="权限">{permissions.length > 0 ? permissions.join(" · ") : "无权限"}</KeyValue>
            <KeyValue label="过期时间">
              {formatTimestamp(session.expires_at)}（{formatCountdown(session.expires_at, now)}）
            </KeyValue>
            <KeyValue label="票据">
              {session.ticket ? <span className="mono">{shortenId(session.ticket, 8, 6)}</span> : DASH}
            </KeyValue>
          </dl>
        </Card>

        <Card>
          <SectionHeader
            title="远程画面"
            description="浏览器不再承载远控画面：请用桌面客户端连接"
          />
          <p className="muted">
            请在 EasyRemote 桌面客户端里连接这台设备：浏览器版只保留会话管理、审批、诊断与历史。
            远控需要硬件解码与原生纹理，浏览器的解码延迟和权限模型都不满足需求。
          </p>
        </Card>

        <Card>
          <SectionHeader
            title="实时指标"
            level={3}
            description="仅展示真实采样的数据；控制面不携带的指标显示破折号。"
          />
          <div className="metrics">
            <MetricTile
              label="传输路径"
              value={transport}
              note={`候选推断：${pathHintLabel(machine.pathHint)}`}
            />
            <MetricTile
              label="延迟（控制通道 RTT）"
              value={latest ? formatRtt(latest.rttMs) : DASH}
              note={latest ? `心跳采样 ${latency.length} 次` : "等待 WebSocket 心跳"}
            />
            <MetricTile
              label="控制通道丢包"
              value={loss === null ? DASH : formatPercent(loss)}
              note="按未响应心跳计数，非媒体丢包"
            />
            <MetricTile
              label="中继端点"
              value={relay ? relay.endpoint : DASH}
              note={relay ? `上限 ${formatBitrate(relay.max_kbps)} · 至 ${formatTimestamp(relay.expires_at)}` : "未分配中继"}
            />
            <MetricTile label="分辨率" value={DASH} note="控制面不携带（peer HostStats）" />
            <MetricTile label="帧率" value={DASH} note="控制面不携带（peer HostStats）" />
            <MetricTile label="码率" value={DASH} note="控制面不携带（peer HostStats）" />
            <MetricTile label="WS 状态" value={wsStatus === "open" ? "已连接" : "未连接"} note="信令通道" />
          </div>
          <InlineNote tone="info">
            分辨率、帧率、码率与媒体丢包由对端 peer 通道上报（PeerMessage::HostStats），浏览器控制台尚未接入该通道，
            因此保持破折号而不是填充估算值。
          </InlineNote>
        </Card>
      </div>

      <div className="inline-actions inline-actions--end">
        <Button variant="secondary" icon="refresh" onClick={() => void refresh(false)}>
          刷新状态
        </Button>
        <Button
          variant="secondary"
          icon="files"
          disabled={!session.permissions.files}
          onClick={() => navigate(`/sessions/${session.id}/files`)}
        >
          文件传输
        </Button>
        <Button
          variant="danger"
          onClick={() => void onEnd()}
          loading={ending}
          disabled={session.state === "ended" || session.state === "rejected" || session.state === "expired"}
        >
          结束会话
        </Button>
      </div>

      {actionError ? (
        <InlineNote tone="danger">
          {actionError.userMessage}（{actionError.displayCode}）
        </InlineNote>
      ) : null}

      <Card>
        <SectionHeader
          title="信令事件"
          level={3}
          description="仅记录本会话收到的 WebSocket 事件，用于排查连接过程。"
        />
        {logs.length === 0 ? (
          <p className="muted">尚未收到该会话的信令事件。</p>
        ) : (
          <ul className="event-log">
            {logs.map((entry, index) => (
              <li key={`${entry.at}-${index}`}>
                <span className="mono event-log__time">
                  {new Date(entry.at).toLocaleTimeString("zh-CN", { hour12: false })}
                </span>
                <span>{entry.text}</span>
              </li>
            ))}
          </ul>
        )}
      </Card>
    </div>
  );
}
