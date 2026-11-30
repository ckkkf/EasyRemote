# EasyRemote Web Console

> ⚠️ **定位变更（2026-11-29）**：本控制台从"客户端"降级为**服务端自带的管理台**。
> 远控画面（WebCodecs + WS 媒体桥）**不再作为产品能力**（拍板 D9）；客户端是 Flutter 应用（ADR-0010）。
> 需求见 [docs/product/requirements.md](../../docs/product/requirements.md)。

React + TypeScript + Vite console for the EasyRemote control plane.

**现在的定位：管理台。** 账号、设备管理、会话审批、审计查询、版本与运营视图。
远控画面（WebCodecs + WS 媒体桥）保留代码但**不作为产品能力**——客户端是 Flutter 应用（ADR-0010），
Web 端不做远控（D9）。控制台消费 `crates/er-proto/src/api.rs` 的 REST 契约与
`crates/er-proto/src/control.rs` 的信令契约，不编造任何指标。

## Commands

```bash
npm run dev        # http://127.0.0.1:5173, proxies /api -> 127.0.0.1:8787
npm run build      # tsc --noEmit + vite build
npm test           # vitest: logic + loopback HTTP/WS integration
npm run e2e        # Playwright: smoke + the real control-plane run below
```

`npm run e2e` needs the debug control plane binary (`cargo build -p er-server`
from the repository root) and the system Chrome; the config uses
`channel: "chrome"` because no Playwright browser bundle is cached here.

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

## Real control-plane run (联调)

`e2e/control-plane.spec.ts` drives the console against a **real er-server**.
Nothing is mocked and no route is stubbed.

How it is wired:

1. `e2e/global-setup.ts` starts `target/debug/er-server` with a temporary
   SQLite database, a random HTTP port, a random UDP relay port, a 1 s
   heartbeat and the console origin in `cors_origins`, waits for
   `/api/v1/healthz` to report `ok`, and passes the coordinates to the workers
   in `ER_E2E_API_BASE` / `ER_E2E_RELAY_ENDPOINT`. It stops the server and
   deletes the temporary directory when the run ends. `test-results/control-plane.json`
   records what ran.
2. The spec points the bundle at that server with
   `window.__ER_API_BASE__` (see `src/lib/apiBase.ts`); the signalling URL is
   derived from the same base. That is the supported way to run the console
   against a control plane on another origin, and it keeps the dev proxy out of
   the test.
3. Steps, all asserted on DOM **and** on the HTTP responses:
   * register an account in the UI (`POST /auth/register`, 201);
   * register the console as a Web device (`POST /devices`, real Ed25519 key
     from WebCrypto, 201) and check the fingerprint and the `erd_` token it
     stores locally;
   * register a second **macOS** device through the REST API with a real
     32-byte Ed25519 key and check that the returned fingerprint equals SHA-256
     of the bytes the test generated;
   * both devices appear in the device list;
   * create a session from the quick-connect dialog: `201`, `state=pending`,
     `controller_device_id` is the console, and the request really carried the
     **device token** rather than the account token;
   * the page shows `REST：等待批准` and the media tiles stay at `—`;
   * the host approves over the API (`200`, `state=approved`, ticket issued);
   * the page switches to `REST：已批准` (REST poll or WS `session_state`);
   * the host submits a real candidate and allocates a real relay tag;
   * the diagnostics page shows that candidate address, the relay endpoint of
     this run, the live heartbeat RTT and the WS state, and still reports
     "未收到 srflx 候选。" because no srflx candidate exists.
4. Screenshots are written to `test-results/`: `devices.png`,
   `session-pending.png`, `session-approved.png`, `diagnostics.png`.

Contract fixes this run forced (each has a test):

* `POST /sessions/{id}/relay` — the console used `GET` while er-server only
  routes `POST`, so diagnostics could never show an allocation.
* device `public_key` — the browser sends standard base64 (with `+`, `/`, `=`);
  er-server only accepted URL-safe unpadded base64, so every registration
  failed. The server now accepts both spellings of the same 32 bytes.
* `/api/v1/ws` — a browser cannot set `Authorization` on a WebSocket upgrade.
  An upgrade from a configured console origin may now authenticate in the
  `hello` frame (token verified by hash); a foreign `Origin` gets 403 and
  clients without `Origin` keep the old header handshake and 401.

Platform limits, unchanged: a browser cannot act as a host (no capture),
cannot inject input into the remote machine, and cannot join the peer channel,
so resolution / fps / bitrate / media loss stay `—`.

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

1. er-server is implemented and the console is now exercised against it end to
   end (see "Real control-plane run"); screens whose routes exist show live
   data, the rest show the server's real error instead of a placeholder.
2. File transfer routes are proposed (`POST/GET /sessions/{id}/files…`); the
   queue runs the real XHR/fetch transports and records the server's error.
3. Change-password route is proposed (`POST /auth/password`).
4. Browser device registration needs WebCrypto Ed25519 (Chrome 113+, Safari 17+).
   Older browsers get an explicit message instead of a fake key.
5. One UI language (Simplified Chinese) is implemented; the selector shows the
   English option as unavailable.
