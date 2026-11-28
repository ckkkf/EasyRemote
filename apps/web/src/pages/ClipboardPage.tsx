import { useEffect, useState } from "react";
import { useSearchParams } from "react-router-dom";
import { sessionsApi, systemApi } from "../api/client";
import { ApiError, toApiError } from "../api/errors";
import type { RuntimeConfigDto, SessionDto } from "../api/types";
import {
  Badge,
  Button,
  Card,
  InlineNote,
  KeyValue,
  SectionHeader,
  Switch,
} from "../components/ui";
import { DASH, formatBytes, formatTimestamp } from "../lib/format";
import { usePrefsStore } from "../store/prefs";
import { useWsStore } from "../store/ws";
import { useToastStore } from "../store/toasts";

export function ClipboardPage(): JSX.Element {
  const clipboardDefault = usePrefsStore((state) => state.prefs.clipboardDefault);
  const setPrefs = usePrefsStore((state) => state.set);
  const push = useToastStore((state) => state.push);
  const wsStatus = useWsStore((state) => state.status);
  const [searchParams] = useSearchParams();
  const sessionId = searchParams.get("session");

  const [config, setConfig] = useState<RuntimeConfigDto | null>(null);
  const [configError, setConfigError] = useState<ApiError | null>(null);
  const [session, setSession] = useState<SessionDto | null>(null);
  const [sessionError, setSessionError] = useState<ApiError | null>(null);

  useEffect(() => {
    let cancelled = false;
    systemApi
      .config()
      .then((dto) => {
        if (!cancelled) {
          setConfig(dto);
          setConfigError(null);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) setConfigError(toApiError(err));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    if (!sessionId) return;
    let cancelled = false;
    sessionsApi
      .get(sessionId)
      .then((dto) => {
        if (!cancelled) {
          setSession(dto);
          setSessionError(null);
        }
      })
      .catch((err: unknown) => {
        if (!cancelled) setSessionError(toApiError(err));
      });
    return () => {
      cancelled = true;
    };
  }, [sessionId]);

  return (
    <div className="page">
      <SectionHeader
        title="剪贴板"
        description="文本剪贴板同步由会话内 peer 通道承载；此页管理默认授权策略与展示当前配置。"
      />

      <div className="grid grid--two">
        <Card>
          <SectionHeader title="默认授权" level={3} description="仅影响新建的控制会话，可在连接对话框中逐次覆盖。" />
          <Switch
            checked={clipboardDefault}
            onChange={(next) => {
              setPrefs({ clipboardDefault: next });
              push({ tone: "info", title: next ? "新建会话默认允许剪贴板同步" : "新建会话默认关闭剪贴板同步" });
            }}
            label="新建控制会话时默认勾选剪贴板"
            description="剪贴板内容会双向经过主机，属于敏感权限。"
          />
          <div className="divider" />
          <dl className="kv-list">
            <KeyValue label="本机浏览器剪贴板 API">
              {typeof navigator !== "undefined" && navigator.clipboard ? "可用" : "不可用"}
            </KeyValue>
            <KeyValue label="信令通道">{wsStatus === "open" ? "已连接" : "未连接"}</KeyValue>
            <KeyValue label="服务端上限（config.clipboard_max_bytes）">
              {config ? formatBytes(config.clipboard_max_bytes) : DASH}
            </KeyValue>
            <KeyValue label="服务端要求审批">
              {config ? (config.require_approval ? "是" : "否") : DASH}
            </KeyValue>
          </dl>
          {configError ? (
            <InlineNote tone="warning">
              无法读取服务端配置：{configError.userMessage}（{configError.displayCode}）。
            </InlineNote>
          ) : null}
        </Card>

        <Card>
          <SectionHeader
            title="当前会话状态"
            level={3}
            description={
              sessionId
                ? `会话 ${sessionId}`
                : "在 URL 后附加 ?session=<会话 ID> 可查看该会话的剪贴板权限。"
            }
          />
          {!sessionId ? (
            <p className="muted">未选择会话。</p>
          ) : session ? (
            <>
              <div className="chips">
                <Badge tone={session.permissions.clipboard ? "success" : "warning"}>
                  {session.permissions.clipboard ? "已授予剪贴板权限" : "未授予剪贴板权限"}
                </Badge>
                <Badge tone={session.state === "active" ? "success" : "neutral"}>
                  会话状态：{session.state}
                </Badge>
              </div>
              <dl className="kv-list">
                <KeyValue label="控制端">{session.controller_name}</KeyValue>
                <KeyValue label="创建时间">{formatTimestamp(session.created_at)}</KeyValue>
                <KeyValue label="剪贴板内容同步">
                  {session.state === "active" && session.permissions.clipboard
                    ? "等待 peer 通道事件（浏览器控制台未接入）"
                    : "不可用"}
                </KeyValue>
              </dl>
              <InlineNote tone="info">
                实时剪贴板内容通过 PeerMessage::Clipboard 在加密对端通道中传输，浏览器控制台不参与该通道，因此不展示内容。
              </InlineNote>
            </>
          ) : sessionError ? (
            <InlineNote tone="warning">
              无法读取会话：{sessionError.userMessage}（{sessionError.displayCode}）。
            </InlineNote>
          ) : (
            <p className="muted">正在读取会话…</p>
          )}
        </Card>
      </div>

      <Card>
        <SectionHeader title="权限说明" level={3} />
        <ul className="plain-list">
          <li>剪贴板同步默认关闭（SessionPermissions::default 中 clipboard=false）。</li>
          <li>开启后，双方复制的文本会实时同步；图片同步需主机上报 clipboard_image 能力。</li>
          <li>内容超过服务端 clipboard_max_bytes 时，对端会返回 ER-7003（剪贴板内容超过大小限制）。</li>
          <li>主机可随时通过 ClipboardControl 关闭同步，届时本机会收到 ER-7001（剪贴板同步已关闭）。</li>
          <li>浏览器受权限模型限制，粘贴需要用户手势；未授权时读取会失败而不是返回空内容。</li>
        </ul>
        <div className="inline-actions">
          <Button
            variant="secondary"
            onClick={() => {
              void navigator.clipboard
                ?.readText()
                .then(() => push({ tone: "success", title: "浏览器剪贴板可读" }))
                .catch(() => push({ tone: "error", title: "浏览器剪贴板读取被拒绝" }));
            }}
            disabled={typeof navigator === "undefined" || !navigator.clipboard}
          >
            测试浏览器剪贴板读取
          </Button>
        </div>
      </Card>
    </div>
  );
}
