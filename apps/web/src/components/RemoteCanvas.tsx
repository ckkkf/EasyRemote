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
  // Touch devices get a trackpad by default: dragging moves the remote cursor by
  // a delta, which is what makes a phone usable for precise control. A mouse
  // keeps absolute positioning.
  const [trackpad, setTrackpad] = useState(() => {
    if (typeof window === "undefined" || !window.matchMedia) return false;
    return window.matchMedia("(pointer: coarse)").matches;
  });
  const gesture = useRef<{ x: number; y: number; at: number; moved: number; longPress?: number }>({
    x: 0,
    y: 0,
    at: 0,
    moved: 0,
  });
  const keyboardRef = useRef<HTMLInputElement | null>(null);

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
      if (trackpad) {
        const state = gesture.current;
        if (state.at === 0) return; // no button down: nothing to drag
        const dx = event.clientX - state.x;
        const dy = event.clientY - state.y;
        state.x = event.clientX;
        state.y = event.clientY;
        state.moved += Math.abs(dx) + Math.abs(dy);
        if (state.moved > 6 && state.longPress) {
          window.clearTimeout(state.longPress);
          state.longPress = undefined;
        }
        if (dx !== 0 || dy !== 0) {
          bridgeRef.current?.sendInput({
            type: "pointer_move",
            x: dx,
            y: dy,
            absolute: false,
            display: 0,
          });
        }
        return;
      }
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
    [normalise, trackpad],
  );

  const onPointerButton = useCallback(
    (event: React.PointerEvent<HTMLCanvasElement>, pressed: boolean) => {
      if (trackpad) {
        const state = gesture.current;
        if (pressed) {
          state.x = event.clientX;
          state.y = event.clientY;
          state.at = Date.now();
          state.moved = 0;
          // Long press sends a right click, the usual trackpad gesture for a
          // context menu.
          state.longPress = window.setTimeout(() => {
            bridgeRef.current?.sendInput({ type: "pointer_button", button: "right", pressed: true });
            bridgeRef.current?.sendInput({ type: "pointer_button", button: "right", pressed: false });
            state.longPress = undefined;
            state.moved = 999; // suppress the click that would follow
          }, 550);
          event.currentTarget.setPointerCapture?.(event.pointerId);
          return;
        }
        if (state.longPress) {
          window.clearTimeout(state.longPress);
          state.longPress = undefined;
        }
        // A short press without movement is a click.
        if (state.moved < 12) {
          bridgeRef.current?.sendInput({ type: "pointer_button", button: "left", pressed: true });
          bridgeRef.current?.sendInput({ type: "pointer_button", button: "left", pressed: false });
        }
        state.at = 0;
        return;
      }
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
    [normalise, trackpad],
  );

  /** Two-finger drag scrolls: touchmove with two active touches. */
  const onTouchMove = useCallback(
    (event: React.TouchEvent<HTMLCanvasElement>) => {
      if (event.touches.length !== 2) return;
      event.preventDefault();
      const touch = event.touches[0];
      if (!touch) return;
      const previous = (touch.target as HTMLElement & { __lastY?: number }).__lastY ?? touch.clientY;
      const delta = previous - touch.clientY;
      (touch.target as HTMLElement & { __lastY?: number }).__lastY = touch.clientY;
      if (Math.abs(delta) > 0.5) {
        bridgeRef.current?.sendInput({ type: "wheel", delta_x: 0, delta_y: Math.round(delta * 2) });
      }
    },
    [],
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
        <button
          type="button"
          className="remote__action"
          onClick={() => setTrackpad((value) => !value)}
          title="触控板模式：拖动移动光标，轻点左键，长按右键"
        >
          {trackpad ? "触控板模式" : "绝对模式"}
        </button>
        <button
          type="button"
          className="remote__action"
          onClick={() => keyboardRef.current?.focus()}
          title="打开软键盘，输入会发送到主机"
        >
          键盘
        </button>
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
          onTouchMove={onTouchMove}
          onKeyDown={(event) => onKey(event, true)}
          onKeyUp={(event) => onKey(event, false)}
        />
        {/* Off-screen input: focusing it raises the soft keyboard, and each
            change is forwarded as a Text event, so a phone can type into the
            remote machine without a physical keyboard. */}
        <input
          ref={keyboardRef}
          className="remote__keyboard"
          aria-hidden="true"
          tabIndex={-1}
          autoComplete="off"
          autoCorrect="off"
          autoCapitalize="off"
          spellCheck={false}
          onChange={(event) => {
            const text = event.target.value;
            if (text.length > 0) {
              bridgeRef.current?.sendInput({ type: "text", text });
              event.target.value = "";
            }
          }}
          onKeyDown={(event) => {
            if (event.key === "Backspace") {
              bridgeRef.current?.sendInput({
                type: "key",
                code: 0x2a,
                pressed: true,
                modifiers: 0,
              });
              bridgeRef.current?.sendInput({
                type: "key",
                code: 0x2a,
                pressed: false,
                modifiers: 0,
              });
              event.preventDefault();
            } else if (event.key === "Enter") {
              bridgeRef.current?.sendInput({ type: "key", code: 0x28, pressed: true, modifiers: 0 });
              bridgeRef.current?.sendInput({ type: "key", code: 0x28, pressed: false, modifiers: 0 });
              event.preventDefault();
            }
          }}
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
