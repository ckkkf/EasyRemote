// Live remote screen for a browser controller.
//
// The component owns nothing but presentation: the MediaBridge does the
// decoding and reports real counters, and this file only renders them. When the
// browser cannot decode, it says so — a static placeholder would be a lie.

import { useCallback, useEffect, useRef, useState } from "react";
import { hidUsage, modifierBit, modifierMask } from "../lib/hid";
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
  const [pin, setPin] = useState("");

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

  /** Normalised coordinates inside the canvas (0..1), the protocol's absolute form. */
  const normalise = useCallback((event: { clientX: number; clientY: number }) => {
    const canvas = canvasRef.current;
    if (!canvas) return null;
    const rect = canvas.getBoundingClientRect();
    if (rect.width === 0 || rect.height === 0) return null;
    const x = Math.min(1, Math.max(0, (event.clientX - rect.left) / rect.width));
    const y = Math.min(1, Math.max(0, (event.clientY - rect.top) / rect.height));
    return { x, y };
  }, []);

  const onPointerMove = useCallback(
    (event: React.PointerEvent<HTMLCanvasElement>) => {
      const point = normalise(event);
      if (!point) return;
      bridgeRef.current?.sendInput({
        type: "pointer_move",
        x: point.x,
        y: point.y,
        absolute: true,
        display: 0,
      });
    },
    [normalise],
  );

  const onPointerButton = useCallback(
    (event: React.PointerEvent<HTMLCanvasElement>, pressed: boolean) => {
      const point = normalise(event);
      if (point) {
        bridgeRef.current?.sendInput({
          type: "pointer_move",
          x: point.x,
          y: point.y,
          absolute: true,
          display: 0,
        });
      }
      const button = event.button === 2 ? "right" : event.button === 1 ? "middle" : "left";
      bridgeRef.current?.sendInput({ type: "pointer_button", button, pressed });
      if (pressed) event.currentTarget.setPointerCapture?.(event.pointerId);
    },
    [normalise],
  );

  const onWheel = useCallback((event: React.WheelEvent<HTMLCanvasElement>) => {
    bridgeRef.current?.sendInput({
      type: "wheel",
      delta_x: Math.round(-event.deltaX),
      delta_y: Math.round(-event.deltaY),
    });
  }, []);

  const onKey = useCallback((event: React.KeyboardEvent<HTMLCanvasElement>, pressed: boolean) => {
    const usage = hidUsage(event.code);
    if (usage === null) return; // unmapped keys are dropped, never guessed
    event.preventDefault();
    const mask = modifierMask(event) | (pressed ? 0 : 0);
    const bit = modifierBit(event.code);
    bridgeRef.current?.sendInput({
      type: "key",
      code: usage,
      pressed,
      // Modifier keys carry their own bit while held; other keys report the
      // modifiers currently down so the host can synthesise shortcuts.
      modifiers: bit !== 0 ? (pressed ? mask | bit : mask & ~bit) : mask,
    });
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
          tabIndex={0}
          onPointerMove={onPointerMove}
          onPointerDown={(event) => onPointerButton(event, true)}
          onPointerUp={(event) => onPointerButton(event, false)}
          onContextMenu={(event) => event.preventDefault()}
          onWheel={onWheel}
          onKeyDown={(event) => onKey(event, true)}
          onKeyUp={(event) => onKey(event, false)}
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

      {stats.pinState === "required" || stats.pinState === "rejected" ? (
        <form
          className="remote__pin"
          onSubmit={(event) => {
            event.preventDefault();
            if (pin.trim().length === 0) return;
            bridgeRef.current?.submitPin(pin.trim());
            setPin("");
          }}
        >
          <label htmlFor="remote-pin">会话 PIN</label>
          <input
            id="remote-pin"
            inputMode="numeric"
            autoComplete="off"
            value={pin}
            onChange={(event) => setPin(event.target.value)}
            placeholder="输入主机屏幕上显示的 PIN"
          />
          <button type="submit">验证</button>
          {stats.pinState === "rejected" ? (
            <span className="remote__pin-error">
              PIN 不正确，剩余 {stats.pinAttemptsLeft} 次
            </span>
          ) : null}
        </form>
      ) : null}
      {stats.pinState === "verified" ? (
        <p className="remote__pin-ok">PIN 已通过，可以操作远程桌面</p>
      ) : null}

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
