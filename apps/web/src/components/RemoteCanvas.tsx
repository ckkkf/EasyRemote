// Live remote screen for a browser controller.
//
// The component owns nothing but presentation: the MediaBridge does the
// decoding and reports real counters, and this file only renders them. When the
// browser cannot decode, it says so — a static placeholder would be a lie.

import { useCallback, useEffect, useRef, useState } from "react";
import {
  emptyStats,
  MediaBridge,
  mediaBridgeUrl,
  type MediaStats,
} from "../lib/mediaBridge";

export interface RemoteCanvasProps {
  sessionId: string;
  deviceId: string;
  deviceToken: string;
  /** Only connect when the session is usable. */
  active: boolean;
}

const DASH = "—";

export function RemoteCanvas({ sessionId, deviceId, deviceToken, active }: RemoteCanvasProps): JSX.Element {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const bridgeRef = useRef<MediaBridge | null>(null);
  const [stats, setStats] = useState<MediaStats>(emptyStats);
  const [supported] = useState(() => MediaBridge.isSupported());

  useEffect(() => {
    if (!active || !supported) return undefined;
    const canvas = canvasRef.current;
    if (!canvas) return undefined;

    const bridge = new MediaBridge({
      url: mediaBridgeUrl(sessionId),
      deviceId,
      deviceToken,
      sessionId,
      canvas,
      onStats: setStats,
    });
    bridgeRef.current = bridge;
    bridge.start();
    return () => {
      bridge.stop();
      bridgeRef.current = null;
    };
  }, [active, supported, sessionId, deviceId, deviceToken]);

  const requestKeyframe = useCallback(() => {
    bridgeRef.current?.requestKeyframe("user requested");
  }, []);

  const statusLabel = (() => {
    if (!supported) return "浏览器不支持 WebCodecs";
    switch (stats.status) {
      case "connecting":
        return "正在连接媒体通道…";
      case "waiting-keyframe":
        return "等待关键帧…";
      case "streaming":
        return "画面实时中";
      case "error":
        return stats.error ?? "媒体通道异常";
      case "unsupported":
        return stats.error ?? "浏览器不支持 WebCodecs";
      default:
        return "未开始";
    }
  })();

  const showCanvas = supported && stats.framesDecoded > 0;

  return (
    <section className="remote">
      <header className="remote__bar">
        <span className={`remote__dot remote__dot--${stats.status}`} aria-hidden="true" />
        <span className="remote__status">{statusLabel}</span>
        <span className="remote__spacer" />
        <span className="remote__metric">
          {stats.framesDecoded > 0 ? `${stats.width}×${stats.height}` : DASH}
        </span>
        <span className="remote__metric">
          {stats.frameIntervalMs > 0 ? `${(1000 / stats.frameIntervalMs).toFixed(0)} fps` : DASH}
        </span>
        <span className="remote__metric">
          {stats.bitrateKbps > 0 ? `${stats.bitrateKbps} kbps` : DASH}
        </span>
        <button type="button" className="remote__action" onClick={requestKeyframe}>
          请求关键帧
        </button>
      </header>

      <div className="remote__stage">
        <canvas
          ref={canvasRef}
          className={showCanvas ? "remote__canvas" : "remote__canvas is-hidden"}
          aria-label="远程画面"
        />
        {!showCanvas ? (
          <div className="remote__placeholder">
            {supported ? (
              <>
                <p>{stats.status === "connecting" ? "正在建立媒体通道…" : "尚无画面"}</p>
                <p className="remote__hint">
                  浏览器通过 WebSocket 接收画面，延迟高于原生客户端；主机端需要允许 Web 媒体回退。
                </p>
              </>
            ) : (
              <>
                <p>此浏览器不支持 WebCodecs</p>
                <p className="remote__hint">
                  请使用 Chrome、Edge 或 Safari 16.4 及以上版本；不支持时不会显示替代图片。
                </p>
              </>
            )}
          </div>
        ) : null}
      </div>

      <footer className="remote__foot">
        <span>已解码 {stats.framesDecoded} 帧</span>
        <span>关键帧 {stats.keyframes}</span>
        <span>解码错误 {stats.decodeErrors}</span>
        <span>等待前丢弃 {stats.droppedBeforeKeyframe}</span>
        {stats.codec ? <span>编解码 {stats.codec}</span> : null}
      </footer>
    </section>
  );
}
