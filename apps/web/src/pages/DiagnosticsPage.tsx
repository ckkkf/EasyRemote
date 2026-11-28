import { useCallback, useEffect, useMemo, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { sessionsApi } from "../api/client";
import { ApiError, toApiError } from "../api/errors";
import type { CandidateDto, RelayAllocation } from "../api/types";
import { Sparkline } from "../components/Sparkline";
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
  TextField,
} from "../components/ui";
import { DASH, formatBitrate, formatPercent, formatRtt, formatTimestamp } from "../lib/format";
import { computePathHint, pathHintLabel } from "../lib/sessionMachine";
import { useWsStore } from "../store/ws";

const KIND_TONE: Record<string, "success" | "accent" | "warning" | "neutral"> = {
  host: "success",
  srflx: "accent",
  relay: "warning",
};

export function DiagnosticsPage(): JSX.Element {
  const [searchParams, setSearchParams] = useSearchParams();
  const initial = searchParams.get("session") ?? "";
  const [input, setInput] = useState(initial);
  const [loadedId, setLoadedId] = useState<string | null>(initial || null);
  const [candidates, setCandidates] = useState<CandidateDto[]>([]);
  const [relay, setRelay] = useState<RelayAllocation | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<ApiError | null>(null);
  const [partialErrors, setPartialErrors] = useState<string[]>([]);

  const latency = useWsStore((state) => state.latency);
  const loss = useWsStore((state) => state.loss);
  const wsStatus = useWsStore((state) => state.status);

  const load = useCallback(async (sessionId: string) => {
    if (!sessionId) return;
    setLoading(true);
    setError(null);
    setPartialErrors([]);
    setCandidates([]);
    setRelay(null);
    const [candidateResult, relayResult] = await Promise.allSettled([
      sessionsApi.candidates(sessionId),
      sessionsApi.relay(sessionId),
    ]);
    const problems: string[] = [];
    if (candidateResult.status === "fulfilled") {
      setCandidates(candidateResult.value.candidates);
    } else {
      problems.push(`候选拉取失败：${toApiError(candidateResult.reason).userMessage}`);
    }
    if (relayResult.status === "fulfilled") {
      setRelay(relayResult.value);
    } else {
      problems.push(`中继查询失败：${toApiError(relayResult.reason).userMessage}`);
    }
    setPartialErrors(problems);
    if (candidateResult.status === "rejected" && relayResult.status === "rejected") {
      setError(toApiError(candidateResult.reason));
    }
    setLoading(false);
  }, []);

  useEffect(() => {
    if (initial) void load(initial);
  }, [initial, load]);

  const pathHint = useMemo(() => computePathHint(candidates, relay), [candidates, relay]);
  const stunCandidates = candidates.filter((candidate) => candidate.kind === "srflx");
  const rttSeries = useMemo(() => latency.map((sample) => sample.rttMs), [latency]);

  const submit = (event: React.FormEvent) => {
    event.preventDefault();
    const id = input.trim();
    if (!id) return;
    setLoadedId(id);
    setSearchParams({ session: id });
    void load(id);
  };

  return (
    <div className="page">
      <SectionHeader
        title="网络诊断"
        description="候选、STUN 反射地址、中继分配与实时 RTT 均来自控制面接口和 WebSocket 心跳。"
        actions={
          loadedId ? (
            <Button variant="secondary" icon="refresh" onClick={() => void load(loadedId)} loading={loading}>
              刷新
            </Button>
          ) : undefined
        }
      />

      <Card>
        <form className="inline-form" onSubmit={submit}>
          <TextField
            label="会话 ID"
            value={input}
            onChange={(event) => setInput(event.target.value)}
            placeholder="ses_..."
            hint="可在连接历史或会话页复制；也可通过 ?session= 直接打开。"
          />
          <Button type="submit" disabled={input.trim() === ""}>
            加载诊断
          </Button>
        </form>
      </Card>

      {!loadedId ? (
        <EmptyState
          icon="activity"
          title="选择会话以查看网络路径"
          description="诊断数据按会话维度获取。先在上方输入会话 ID。"
        />
      ) : null}

      {loading ? (
        <Card>
          <Skeleton lines={4} />
        </Card>
      ) : null}

      {error ? <ErrorState title="诊断数据不可用" error={error} onRetry={() => loadedId && void load(loadedId)} /> : null}

      {partialErrors.length > 0 ? (
        <InlineNote tone="warning">
          {partialErrors.join("；")}。以下仅展示成功获取的部分。
        </InlineNote>
      ) : null}

      {!loading && loadedId && candidates.length === 0 && !error ? (
        <InlineNote tone="info">
          该会话尚未上报任何网络候选（可能还在等待批准，或双方尚未交换候选）。
        </InlineNote>
      ) : null}

      {candidates.length > 0 ? (
        <Card>
          <SectionHeader
            title="候选列表"
            level={3}
            description={`共 ${candidates.length} 个候选 · 路径推断：${pathHintLabel(pathHint)}`}
          />
          <div className="candidate-table" role="table" aria-label="网络候选">
            <div className="candidate-table__head" role="row">
              <span role="columnheader">类型</span>
              <span role="columnheader">地址</span>
              <span role="columnheader">协议</span>
              <span role="columnheader">优先级</span>
              <span role="columnheader">关联地址</span>
            </div>
            {candidates.map((candidate) => (
              <div key={`${candidate.kind}-${candidate.address}-${candidate.protocol}`} className="candidate-table__row" role="row">
                <span role="cell">
                  <Badge tone={KIND_TONE[candidate.kind] ?? "neutral"}>{candidate.kind}</Badge>
                </span>
                <span role="cell" className="mono">
                  {candidate.address}
                </span>
                <span role="cell">{candidate.protocol || DASH}</span>
                <span role="cell">{candidate.priority}</span>
                <span role="cell" className="mono">
                  {candidate.related || DASH}
                </span>
              </div>
            ))}
          </div>
        </Card>
      ) : null}

      <div className="grid grid--two">
        <Card>
          <SectionHeader
            title="STUN 结果"
            level={3}
            description="server-reflexive 候选即 STUN 反射地址；没有该类型候选表示尚未完成 STUN 探测。"
          />
          {stunCandidates.length === 0 ? (
            <p className="muted">未收到 srflx 候选。</p>
          ) : (
            <ul className="plain-list">
              {stunCandidates.map((candidate) => (
                <li key={candidate.address} className="mono">
                  {candidate.address}
                  {candidate.related ? `（本地：${candidate.related}）` : ""}
                </li>
              ))}
            </ul>
          )}
          <dl className="kv-list">
            <KeyValue label="中继端点">{relay ? relay.endpoint : DASH}</KeyValue>
            <KeyValue label="中继带宽上限">{relay ? formatBitrate(relay.max_kbps) : DASH}</KeyValue>
            <KeyValue label="中继有效期">{relay ? formatTimestamp(relay.expires_at) : DASH}</KeyValue>
          </dl>
        </Card>

        <Card>
          <SectionHeader
            title="RTT（控制通道心跳）"
            level={3}
            description="每条 ping/pong 的真实往返时间，来自 /api/v1/ws 心跳。"
          />
          <Sparkline
            values={rttSeries}
            label="控制通道 RTT"
            format={(value) => formatRtt(value)}
          />
          <dl className="kv-list">
            <KeyValue label="最新 RTT">
              {latency.length > 0 ? formatRtt(latency[latency.length - 1]?.rttMs ?? null) : DASH}
            </KeyValue>
            <KeyValue label="心跳丢包">{loss === null ? DASH : formatPercent(loss)}</KeyValue>
            <KeyValue label="信令状态">{wsStatus === "open" ? "已连接" : "未连接"}</KeyValue>
          </dl>
          <InlineNote tone="info">
            媒体丢包由 peer 通道的媒体反馈（Feedback）提供，控制面不暴露；此处仅展示控制通道心跳的丢包比例。
          </InlineNote>
        </Card>
      </div>
    </div>
  );
}
