import { useCallback, useEffect, useMemo, useState } from "react";
import { Link } from "react-router-dom";
import { sessionsApi, unwrapHistory } from "../api/client";
import { pathKindLabel, pathKindTone } from "../lib/sessionMachine";
import { ApiError, toApiError } from "../api/errors";
import {
  SESSION_MODE_LABEL,
  isTerminalSessionState,
  type SessionDto,
  type SessionState,
} from "../api/types";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  SectionHeader,
  Skeleton,
} from "../components/ui";
import { Icon } from "../components/Icon";
import { describePermissions } from "../lib/permissions";
import { formatTimestamp, shortenId } from "../lib/format";

const STATE_TONE: Record<SessionState, "neutral" | "success" | "warning" | "danger" | "accent"> = {
  pending: "warning",
  approved: "accent",
  active: "success",
  ended: "neutral",
  rejected: "danger",
  expired: "danger",
};

const STATE_LABEL: Record<SessionState, string> = {
  pending: "等待批准",
  approved: "已批准",
  active: "进行中",
  ended: "已结束",
  rejected: "已拒绝",
  expired: "已过期",
};

type Filter = "all" | "active" | "finished";

export function HistoryPage(): JSX.Element {
  const [sessions, setSessions] = useState<SessionDto[]>([]);
  const [status, setStatus] = useState<"loading" | "ready" | "error">("loading");
  const [error, setError] = useState<ApiError | null>(null);
  const [filter, setFilter] = useState<Filter>("all");

  const load = useCallback(async () => {
    setStatus("loading");
    try {
      const payload = await sessionsApi.history({ limit: 50 });
      setSessions(unwrapHistory(payload));
      setStatus("ready");
      setError(null);
    } catch (err) {
      setError(toApiError(err));
      setStatus("error");
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  const visible = useMemo(() => {
    if (filter === "all") return sessions;
    if (filter === "active") return sessions.filter((session) => !isTerminalSessionState(session.state));
    return sessions.filter((session) => isTerminalSessionState(session.state));
  }, [sessions, filter]);

  return (
    <div className="page">
      <SectionHeader
        title="连接历史"
        description="最近 50 条会话记录，来自控制面 /sessions/history。"
        actions={
          <Button variant="secondary" icon="refresh" onClick={() => void load()} loading={status === "loading"}>
            刷新
          </Button>
        }
      />

      <div className="segmented" role="radiogroup" aria-label="筛选会话">
        {([
          ["all", "全部"],
          ["active", "进行中"],
          ["finished", "已结束"],
        ] as Array<[Filter, string]>).map(([value, label]) => (
          <button
            key={value}
            type="button"
            role="radio"
            aria-checked={filter === value}
            className={`segmented__item${filter === value ? " is-active" : ""}`}
            onClick={() => setFilter(value)}
          >
            {label}
          </button>
        ))}
      </div>

      {status === "loading" && sessions.length === 0 ? (
        <Card>
          <Skeleton lines={5} />
        </Card>
      ) : null}

      {status === "error" ? (
        <ErrorState
          title="无法获取连接历史"
          error={error}
          onRetry={() => void load()}
        />
      ) : null}

      {status === "ready" && visible.length === 0 ? (
        <EmptyState
          icon="history"
          title={filter === "all" ? "还没有会话记录" : "没有符合条件的会话"}
          description={filter === "all" ? "发起一次远程连接后，记录会出现在这里。" : "切换筛选条件试试。"}
        />
      ) : null}

      {visible.length > 0 ? (
        <div className="history">
          {visible.map((session) => (
            <Link key={session.id} to={`/sessions/${session.id}`} className="history-row">
              <span className="history-row__icon" aria-hidden="true">
                <Icon name={session.mode === "files" ? "files" : "monitor"} size={18} />
              </span>
              <div className="history-row__main">
                <div className="history-row__title">
                  <span>{session.controller_name}</span>
                  <Badge tone={STATE_TONE[session.state]}>{STATE_LABEL[session.state]}</Badge>
                  <Badge tone="neutral">{SESSION_MODE_LABEL[session.mode]}</Badge>
                  {pathKindLabel(session.path_kind) ? (
                    <Badge tone={pathKindTone(session.path_kind) ?? "neutral"}>
                      {pathKindLabel(session.path_kind)}
                    </Badge>
                  ) : null}
                </div>
                <p className="history-row__meta">
                  {formatTimestamp(session.created_at)} · 权限：
                  {describePermissions(session.permissions).join(" · ") || "无"}
                </p>
              </div>
              <span className="history-row__id mono">{shortenId(session.id)}</span>
              <Icon name="chevron" size={16} />
            </Link>
          ))}
        </div>
      ) : null}
    </div>
  );
}
