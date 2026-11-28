import { useEffect, useMemo, useRef, useState } from "react";
import { Link, useParams } from "react-router-dom";
import { sessionsApi } from "../api/client";
import { ApiError, toApiError } from "../api/errors";
import type { SessionDto } from "../api/types";
import { Icon } from "../components/Icon";
import {
  Badge,
  Button,
  Card,
  EmptyState,
  ErrorState,
  InlineNote,
  ProgressBar,
  SectionHeader,
  Skeleton,
  TextField,
} from "../components/ui";
import { formatBytes, formatDuration, formatPercent } from "../lib/format";
import { overallProgress } from "../lib/transferQueue";
import { useFilesStore } from "../store/files";
import { useNow } from "../hooks/useNow";

const STATUS_LABEL: Record<string, string> = {
  queued: "排队中",
  running: "传输中",
  done: "已完成",
  failed: "失败",
  cancelled: "已取消",
};

function statusTone(status: string): "neutral" | "accent" | "success" | "danger" {
  if (status === "done") return "success";
  if (status === "failed" || status === "cancelled") return "danger";
  if (status === "running") return "accent";
  return "neutral";
}

export function FilesPage(): JSX.Element {
  const { sessionId = "" } = useParams();
  const now = useNow(1000);
  const tasks = useFilesStore((state) => state.tasks);
  const enqueueUpload = useFilesStore((state) => state.enqueueUpload);
  const enqueueDownload = useFilesStore((state) => state.enqueueDownload);
  const cancel = useFilesStore((state) => state.cancel);
  const retry = useFilesStore((state) => state.retry);
  const remove = useFilesStore((state) => state.remove);
  const clearFinished = useFilesStore((state) => state.clearFinished);
  const fileInput = useRef<HTMLInputElement>(null);

  const [session, setSession] = useState<SessionDto | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<ApiError | null>(null);
  const [transferId, setTransferId] = useState("");
  const [downloadName, setDownloadName] = useState("");

  const sessionTasks = useMemo(
    () => tasks.filter((task) => task.sessionId === sessionId),
    [tasks, sessionId],
  );

  useEffect(() => {
    let cancelled = false;
    setLoading(true);
    sessionsApi
      .get(sessionId)
      .then((dto) => {
        if (!cancelled) {
          setSession(dto);
          setError(null);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) setError(toApiError(err));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [sessionId]);

  const active = session?.state === "active";
  const canTransfer = Boolean(active && session?.permissions.files);

  const onUploadPicked = (files: FileList | null) => {
    if (!files || !canTransfer) return;
    for (const file of Array.from(files)) enqueueUpload(sessionId, file);
    if (fileInput.current) fileInput.current.value = "";
  };

  const startDownload = () => {
    const id = transferId.trim();
    if (!id || !canTransfer) return;
    enqueueDownload(sessionId, id, downloadName.trim() || id);
    setTransferId("");
    setDownloadName("");
  };

  if (loading && !session) {
    return (
      <div className="page">
        <Card>
          <Skeleton lines={5} />
        </Card>
      </div>
    );
  }

  if (error && !session) {
    return (
      <div className="page">
        <ErrorState title="无法加载会话" error={error} onRetry={() => window.location.reload()} />
      </div>
    );
  }

  return (
    <div className="page">
      <div className="page__back">
        <Link to={`/sessions/${sessionId}`} className="back-link">
          <Icon name="arrow-left" size={16} /> 返回会话
        </Link>
      </div>

      <SectionHeader
        title="文件传输"
        description="上传与下载都会真实发起 HTTP 请求并展示实际进度；失败原因来自服务端 ER-code。"
        actions={
          <>
            <Badge tone={canTransfer ? "success" : "warning"}>
              {canTransfer ? "文件通道就绪" : "不可用"}
            </Badge>
            <Button variant="ghost" size="sm" onClick={clearFinished} disabled={sessionTasks.length === 0}>
              清理已完成
            </Button>
          </>
        }
      />

      {!canTransfer ? (
        <InlineNote tone="warning">
          文件通道仅在会话进行中且授予了文件权限时可用。当前会话状态：
          {session ? ` ${session.state}` : "未知"}
          {session && !session.permissions.files ? "（未授予文件权限）" : ""}。
        </InlineNote>
      ) : null}

      <div className="grid grid--two">
        <Card>
          <SectionHeader title="上传到主机" level={3} description="TODO(api)：POST /sessions/{id}/files，服务端尚未实现时返回 ER-9006。" />
          <input
            ref={fileInput}
            type="file"
            multiple
            className="sr-only"
            id="file-upload"
            aria-label="选择要上传的文件"
            disabled={!canTransfer}
            onChange={(event) => onUploadPicked(event.target.files)}
          />
          <div className="inline-actions">
            <Button
              icon="upload"
              disabled={!canTransfer}
              onClick={() => fileInput.current?.click()}
            >
              选择文件上传
            </Button>
            <span className="muted">单文件大小上限由服务端 config.file_chunk_size 与策略决定。</span>
          </div>
        </Card>

        <Card>
          <SectionHeader title="按传输 ID 下载" level={3} description="主机发起文件提议后，使用传输 ID 拉取内容。" />
          <TextField
            label="传输 ID"
            value={transferId}
            onChange={(event) => setTransferId(event.target.value)}
            placeholder="tr_..."
            disabled={!canTransfer}
          />
          <TextField
            label="保存文件名"
            value={downloadName}
            onChange={(event) => setDownloadName(event.target.value)}
            placeholder="report.pdf"
            disabled={!canTransfer}
          />
          <Button icon="download" onClick={startDownload} disabled={!canTransfer || transferId.trim() === ""}>
            下载
          </Button>
        </Card>
      </div>

      <Card>
        <SectionHeader
          title="传输队列"
          level={3}
          description={sessionTasks.length > 0 ? `${sessionTasks.length} 个任务` : undefined}
        />
        {sessionTasks.length === 0 ? (
          <EmptyState
            icon="files"
            title="队列为空"
            description="会话进行中时可选择文件上传，或按传输 ID 下载。"
          />
        ) : (
          <ul className="transfer-list">
            {sessionTasks.map((task) => {
              const progress = overallProgress(task);
              const running = task.status === "running" || task.status === "queued";
              return (
                <li key={task.id} className="transfer-item">
                  <span className={`transfer-item__icon transfer-item__icon--${task.direction}`} aria-hidden="true">
                    <Icon name={task.direction === "upload" ? "upload" : "download"} size={18} />
                  </span>
                  <div className="transfer-item__body">
                    <div className="transfer-item__head">
                      <span className="transfer-item__name">{task.name}</span>
                      <Badge tone={statusTone(task.status)}>{STATUS_LABEL[task.status]}</Badge>
                    </div>
                    <ProgressBar
                      value={progress}
                      label={`${task.name} 传输进度`}
                      tone={task.status === "failed" || task.status === "cancelled" ? "danger" : "accent"}
                    />
                    <div className="transfer-item__meta">
                      <span>
                        {formatBytes(task.transferred)}
                        {task.size !== null ? ` / ${formatBytes(task.size)}` : ""}
                      </span>
                      <span>{progress === null ? "大小未知" : formatPercent(progress, 0)}</span>
                      {task.startedAt && task.status === "running" ? (
                        <span>已用 {formatDuration(now - task.startedAt)}</span>
                      ) : null}
                      {task.attempt > 1 ? <span>第 {task.attempt} 次尝试</span> : null}
                    </div>
                    {task.error ? (
                      <p className="transfer-item__error">
                        {task.error.message}
                        {task.error.code ? `（${task.error.code}）` : ""}
                      </p>
                    ) : null}
                  </div>
                  <div className="transfer-item__actions">
                    {running ? (
                      <Button size="sm" variant="ghost" onClick={() => cancel(task.id)}>
                        取消
                      </Button>
                    ) : null}
                    {task.status === "failed" || task.status === "cancelled" ? (
                      <Button size="sm" variant="secondary" onClick={() => retry(task.id)}>
                        重试
                      </Button>
                    ) : null}
                    {task.status !== "queued" && task.status !== "running" ? (
                      <Button size="sm" variant="ghost" onClick={() => remove(task.id)}>
                        移除
                      </Button>
                    ) : null}
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </Card>

      <InlineNote tone="info">
        TODO(api)：crates/er-proto/src/api.rs 尚未定义文件端点，当前控制台按会话作用域猜测路由
        （POST/GET /sessions/&lt;id&gt;/files…）。服务端补齐后无需改动 UI；在此之前所有请求都会以真实错误落盘到队列。
      </InlineNote>
    </div>
  );
}
