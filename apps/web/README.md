# EasyRemote Web Console

React + TypeScript + Vite console for the EasyRemote control plane. It is a
**controller / observer UI**: it consumes the REST contract in
`crates/er-proto/src/api.rs` and the signalling contract in
`crates/er-proto/src/control.rs`. It never fabricates session metrics.

## Commands

```bash
npm run dev        # http://127.0.0.1:5173, proxies /api -> 127.0.0.1:8787
npm run build      # tsc --noEmit + vite build
npm test           # vitest: logic + loopback HTTP/WS integration
npm run e2e        # Playwright smoke (uses system Chrome, no browser download)
```

## Architecture

```
src/api/        contract types, ER registry, strict fetch client, frame codec, WS client
src/lib/        pure logic: formatters, permissions, session reducer, transfer queue
src/store/      zustand stores: auth, health, devices, prefs, files, web device, ws
src/components/ design system + shell, modal (focus trap), toaster, approval dialog
src/pages/      login, devices, device detail, session, files, history,
                diagnostics, clipboard, settings, account
tests/          vitest unit + real loopback integration tests
e2e/            Playwright smoke tests (screenshots in test-results/)
```

### HTTP

`api/http.ts` owns: base URL (`/api/v1`), request id (`X-Request-Id`),
timeouts, cancellation, one automatic refresh-and-retry on 401, and
normalisation of every failure into `ApiError` (ER code, Chinese text, request
id, retryability). Concurrent 401s share a single refresh; a token rotated by a
parallel request is retried without refreshing again.

### WebSocket

The signalling socket speaks the shared frame container from `framing.rs`:
magic `ER`, version 1, kind 7 (Signal), u32 BE length, UTF-8 JSON payload.
Plain JSON text frames are also accepted. Heartbeats (`ping`/`pong`) produce the
only latency numbers the console displays; missed heartbeats produce the
control-channel loss ratio.

### Honest-data policy

* Missing values render as `—`.
* Media statistics (resolution / fps / bitrate / media loss) travel on the peer
  channel (`PeerMessage::HostStats`, `media::Feedback`), which a browser console
  cannot join. They stay `—` with an explanatory note instead of estimates.
* Unimplemented control-plane routes are marked `TODO(api)` in code and surface
  the real error (`ER-9006`, 404, …) in the UI.
* With no backend the shell shows "控制面服务不可用"; pages show empty/error
  states. Nothing crashes.

## Session state machine

`request → awaiting approval → connecting → connected → disconnected`
(with `rejected` / `failed` terminals). REST polling and WebSocket events feed
the same reducer; backwards transitions and foreign session events are ignored,
terminal phases are sticky, and repeated identical polls are idempotent so the
live timer does not reset.

## Auth storage

Access/refresh tokens live in memory and a `sessionStorage` snapshot for tab
reloads. Closing the tab signs the console out. A production deployment behind
an XSS-hardened origin may prefer an http-only cookie exchange; noted for the
lead rather than fabricated here.

## Accessibility & theming

Keyboard-operable tabs, switches (`role="switch"`), permission checkboxes,
focus-trapped modal with Esc, skip link, visible focus rings, `aria-live`
toasts and status regions. Dark/light tokens in `styles/global.css`, persisted
in `localStorage`, honouring `prefers-reduced-motion`.

## Known limitations

1. er-server is not implemented yet; every screen has been verified against its
   offline state and against a temporary mock for layout QA.
2. File transfer routes are proposed (`POST/GET /sessions/{id}/files…`); the
   queue runs the real XHR/fetch transports and records the server's error.
3. Change-password route is proposed (`POST /auth/password`).
4. Browser device registration needs WebCrypto Ed25519 (Chrome 113+, Safari 17+).
   Older browsers get an explicit message instead of a fake key.
5. One UI language (Simplified Chinese) is implemented; the selector shows the
   English option as unavailable.
