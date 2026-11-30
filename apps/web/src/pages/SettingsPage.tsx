import { LANGUAGES, useT } from '../i18n';
import type { Language } from '../i18n';
import { useEffect, useState } from "react";
import { networksApi, systemApi } from "../api/client";
import { ApiError, toApiError } from "../api/errors";
import type { RuntimeConfigDto, VersionDto } from "../api/types";
import {
  Badge,
  Button,
  Card,
  InlineNote,
  KeyValue,
  SectionHeader,
  SelectField,
  TextField,
} from "../components/ui";
import { DASH, formatBytes } from "../lib/format";
import { networkRotateWarning } from "../lib/sessionMachine";
import {
  BITRATE_MAX,
  BITRATE_MIN,
  QUALITY_PROFILES,
  type QualityPreset,
  usePrefsStore,
} from "../store/prefs";
import { useToastStore } from "../store/toasts";

const QUALITY_LABEL: Record<QualityPreset, string> = {
  balanced: "均衡",
  high: "高清",
  ultra: "超清",
};

export function SettingsPage(): JSX.Element {
  const { language, setLanguage, t } = useT();
  const prefs = usePrefsStore((state) => state.prefs);
  const setPrefs = usePrefsStore((state) => state.set);
  const setQuality = usePrefsStore((state) => state.setQuality);
  const reset = usePrefsStore((state) => state.reset);
  const push = useToastStore((state) => state.push);

  const [config, setConfig] = useState<RuntimeConfigDto | null>(null);
  const [rotating, setRotating] = useState(false);
  const [rotateError, setRotateError] = useState<ApiError | null>(null);
  const [version, setVersion] = useState<VersionDto | null>(null);
  const [configError, setConfigError] = useState<ApiError | null>(null);
  const [bitrateDraft, setBitrateDraft] = useState(String(prefs.bitrateKbps));

  const rotateNetwork = async () => {
    setRotating(true);
    setRotateError(null);
    try {
      const rotated = await networksApi.rotate();
      useToastStore.getState().push({
        tone: "info",
        title: "网络密钥已轮换",
        description: `现在是第 ${rotated.version} 版；设备需要重新入网`,
      });
    } catch (err) {
      setRotateError(toApiError(err));
    } finally {
      setRotating(false);
    }
  };

  useEffect(() => {
    setBitrateDraft(String(prefs.bitrateKbps));
  }, [prefs.bitrateKbps]);

  useEffect(() => {
    let cancelled = false;
    Promise.allSettled([systemApi.config(), systemApi.version()]).then(([configResult, versionResult]) => {
      if (cancelled) return;
      if (configResult.status === "fulfilled") {
        setConfig(configResult.value);
        setConfigError(null);
      } else {
        setConfigError(toApiError(configResult.reason));
      }
      if (versionResult.status === "fulfilled") setVersion(versionResult.value);
    });
    return () => {
      cancelled = true;
    };
  }, []);

  const commitBitrate = () => {
    const value = Number(bitrateDraft);
    if (!Number.isFinite(value)) {
      setBitrateDraft(String(prefs.bitrateKbps));
      return;
    }
    setPrefs({ bitrateKbps: value });
    push({ tone: "info", title: "码率偏好已保存到本机" });
  };

  return (
    <div className="page">
      <SectionHeader
        title="设置"
        description="画质、码率与编码器偏好保存在本机；控制面目前不接受这些字段，实际参数由对端 VideoProfile 协商。"
      />

      <Card>
        <SectionHeader title="画质" level={3} description="预设只改变本机偏好，不会伪造会话参数。" />
        <div className="segmented" role="radiogroup" aria-label="画质预设">
          {(Object.keys(QUALITY_PROFILES) as QualityPreset[]).map((preset) => (
            <button
              key={preset}
              type="button"
              role="radio"
              aria-checked={prefs.quality === preset}
              className={`segmented__item${prefs.quality === preset ? " is-active" : ""}`}
              onClick={() => setQuality(preset)}
            >
              {QUALITY_LABEL[preset]} · {QUALITY_PROFILES[preset].bitrateKbps / 1000} Mbps /{" "}
              {QUALITY_PROFILES[preset].fps} fps
            </button>
          ))}
        </div>

        <div className="grid grid--two">
          <SelectField
            label="帧率上限"
            value={String(prefs.fps)}
            options={[
              { value: "30", label: "30 fps" },
              { value: "60", label: "60 fps" },
              { value: "120", label: "120 fps" },
            ]}
            onChange={(event) => setPrefs({ fps: Number(event.target.value) as 30 | 60 | 120 })}
            hint="对端可能以更低帧率协商。"
          />
          <SelectField
            label="编码器偏好"
            value={prefs.encoder}
            options={[
              { value: "auto", label: "自动选择" },
              { value: "hardware", label: "优先硬件编码" },
              { value: "software", label: "优先软件编码" },
            ]}
            onChange={(event) => setPrefs({ encoder: event.target.value as typeof prefs.encoder })}
            hint="浏览器作为控制端不编码，此偏好用于桌面主机的会话建议。"
          />
        </div>

        <div className="range-row">
          <label className="field__label" htmlFor="bitrate-range">
            目标码率
          </label>
          <input
            id="bitrate-range"
            type="range"
            min={BITRATE_MIN}
            max={BITRATE_MAX}
            step={500}
            value={prefs.bitrateKbps}
            onChange={(event) => setPrefs({ bitrateKbps: Number(event.target.value) })}
            aria-valuetext={`${prefs.bitrateKbps} kbps`}
          />
          <div className="range-row__value">
            <TextField
              label="码率（kbps）"
              id="bitrate-number"
              type="number"
              min={BITRATE_MIN}
              max={BITRATE_MAX}
              step={500}
              value={bitrateDraft}
              onChange={(event) => setBitrateDraft(event.target.value)}
              onBlur={commitBitrate}
            />
          </div>
        </div>
        <p className="muted">范围 {BITRATE_MIN}–{BITRATE_MAX} kbps，保存时自动收敛到区间内。</p>
      </Card>

      <div className="grid grid--two">
        <Card>
          <SectionHeader title="外观与语言" level={3} />
          <fieldset className="radio-group">
            <legend className="field__label">主题</legend>
            <label className="radio-item">
              <input
                type="radio"
                name="theme"
                value="dark"
                checked={prefs.theme === "dark"}
                onChange={() => setPrefs({ theme: "dark" })}
              />
              深色（玻璃拟态）
            </label>
            <label className="radio-item">
              <input
                type="radio"
                name="theme"
                value="light"
                checked={prefs.theme === "light"}
                onChange={() => setPrefs({ theme: "light" })}
              />
              浅色
            </label>
          </fieldset>
          <SelectField
            label={t('settings.language')}
            value={language}
            options={LANGUAGES}
            onChange={(event) => setLanguage(event.target.value as Language)}
            hint={t('settings.language.hint')}
          />
        </Card>

        <Card>
          <SectionHeader title="重置" level={3} description="恢复本机偏好默认值，不影响服务端数据。" />
          <div className="inline-actions">
            <Button
              variant="secondary"
              onClick={() => {
                reset();
                push({ tone: "info", title: "已恢复默认偏好" });
              }}
            >
              恢复默认设置
            </Button>
          </div>
        </Card>
      </div>

      <Card>
        <SectionHeader
          title="网络安全"
          level={3}
          description="轮换账号的入网密钥。旧密钥会立刻失效。"
        />
        <p className="muted">
          密钥泄露、或想把某台设备彻底挡在网络外时用。**代价**：该账号下所有设备都要重新入网，
          正在跑的会话会断开——这也是为什么它没做成一个「随手点」的按钮。
        </p>
        <Button
          variant="danger"
          loading={rotating}
          onClick={() => {
            const count = 0; // 这台浏览器不知道账号下有多少设备；文案按「所有设备」说
            if (window.confirm(networkRotateWarning(count))) {
              void rotateNetwork();
            }
          }}
        >
          轮换网络密钥
        </Button>
        {rotateError ? (
          <InlineNote tone="warning">
            轮换失败：{rotateError.userMessage}（{rotateError.displayCode}）
          </InlineNote>
        ) : null}
      </Card>

      <Card>
        <SectionHeader
          title="服务端配置"
          level={3}
          description="来自 GET /api/v1/config 与 /version，只读。"
          actions={config ? <Badge tone="success">已接入</Badge> : <Badge tone="warning">不可用</Badge>}
        />
        {config ? (
          <dl className="kv-list kv-list--two">
            <KeyValue label="协议版本">v{config.protocol_version}</KeyValue>
            <KeyValue label="最低客户端版本">{config.min_app_version}</KeyValue>
            <KeyValue label="会话票据 TTL">{config.session_ticket_ttl_secs} 秒</KeyValue>
            <KeyValue label="强制审批">{config.require_approval ? "是" : "否"}</KeyValue>
            <KeyValue label="中继">{config.relay_enabled ? "启用" : "禁用"}</KeyValue>
            <KeyValue label="剪贴板上限">{formatBytes(config.clipboard_max_bytes)}</KeyValue>
            <KeyValue label="文件分片大小">{formatBytes(config.file_chunk_size)}</KeyValue>
            <KeyValue label="心跳间隔">{config.heartbeat_ms} ms</KeyValue>
          </dl>
        ) : configError ? (
          <InlineNote tone="warning">
            无法读取配置：{configError.userMessage}（{configError.displayCode}）。
          </InlineNote>
        ) : (
          <p className="muted">正在读取…</p>
        )}

        <div className="divider" />
        <dl className="kv-list kv-list--two">
          <KeyValue label="最新版本">{version?.latest_version ?? DASH}</KeyValue>
          <KeyValue label="最低支持版本">{version?.min_supported_version ?? DASH}</KeyValue>
          <KeyValue label="协议版本">{version ? `v${version.protocol_version}` : DASH}</KeyValue>
          <KeyValue label="发布说明">
            {version?.release_notes_url ? (
              <a href={version.release_notes_url} target="_blank" rel="noreferrer">
                {version.release_notes_url}
              </a>
            ) : (
              DASH
            )}
          </KeyValue>
        </dl>
      </Card>
    </div>
  );
}
