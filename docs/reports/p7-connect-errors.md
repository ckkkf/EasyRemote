
## 连接阶段 → 业务错误码（P7-T1/T11）

阶段号来自 moonlight-common-c 的 `Limelight.h`（`STAGE_*`），映射在 `connect_error_code()`。

| 阶段 | 值 | 错误码 | 用户看到的话 |
|---|---|---|---|
| `STAGE_NAME_RESOLUTION` | 2 | `ER-2002` NetNoCandidatePair | 网络不通/域名解析失败 |
| `STAGE_AUDIO_STREAM_INIT` | 3 | `ER-4006` SessionHandshakeFailed | 对端没接受握手 |
| `STAGE_RTSP_HANDSHAKE` | 4 | `ER-4006` SessionHandshakeFailed | 握手失败（证书/端口/口令） |
| `STAGE_CONTROL_STREAM_INIT` | 5 | `ER-4006` SessionHandshakeFailed | 控制流建不起来 |
| `STAGE_VIDEO_STREAM_INIT` | 6 | `ER-4006` SessionHandshakeFailed | 视频流建不起来 |
| `STAGE_INPUT_STREAM_INIT` | 7 | `ER-4006` SessionHandshakeFailed | 输入流建不起来 |
| `STAGE_CONTROL_STREAM_START` | 8 | `ER-3009` NetPathDegraded | 流启动失败，路径劣化 |
| `STAGE_VIDEO_STREAM_START` | 9 | `ER-3009` NetPathDegraded | 同上 |
| `STAGE_AUDIO_STREAM_START` | 10 | `ER-3009` NetPathDegraded | 同上 |
| `STAGE_INPUT_STREAM_START` | 11 | `ER-3009` NetPathDegraded | 同上 |
| 其它 | — | `ER-9001` InternalError | 未知错误（日志里有阶段号） |
