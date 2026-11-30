//! 「待移出虚拟网」队列的 HTTP 实现（G37）。
//!
//! 为什么放这里而不是 `er-mesh`：`er-mesh` 只做网络，刻意不引 HTTP 依赖；
//! 契约（`PendingSource`）在 `er-proto`，流程（`sweep`）在 `er-mesh`，
//! 传输实现落在这个已经有 reqwest 的 crate 里。

use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_proto::api::{AckRemovalsRequest, PendingRemovalsDto};
use er_proto::reaper::PendingSource;

const INTERNAL_TOKEN_HEADER: &str = "x-er-internal-token";

/// 通过控制面的内部接口取清单与确认。
pub struct HttpPendingSource {
    base_url: String,
    internal_token: String,
    http: reqwest::Client,
}

impl HttpPendingSource {
    /// `base_url` 形如 `https://control.example.com`（不带 `/api/v1`）。
    pub fn new(base_url: impl Into<String>, internal_token: impl Into<String>) -> Result<Self> {
        let base_url = base_url.into();
        if base_url.trim().is_empty() {
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigMissing,
                "the reaper needs a control plane URL",
            ));
        }
        let internal_token = internal_token.into();
        if internal_token.trim().is_empty() {
            // 空令牌发过去只会拿到 403，早点说清楚比让人猜好。
            return Err(EasyRemoteError::new(
                ErrorCode::ConfigMissing,
                "the internal endpoint needs a token",
            ));
        }
        let http = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|_| {
                EasyRemoteError::new(ErrorCode::InternalError, "cannot build HTTP client")
            })?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            internal_token,
            http,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}/internal/network/{path}", self.base_url)
    }
}

/// 把网络错误折成一句能读的话（不外泄内部地址）。
fn describe(context: &str, error: impl std::fmt::Display) -> String {
    format!("{context}: {error}")
}

impl PendingSource for HttpPendingSource {
    async fn fetch(&mut self) -> std::result::Result<Vec<String>, String> {
        let response = self
            .http
            .get(self.url("pending-removals"))
            .header(INTERNAL_TOKEN_HEADER, &self.internal_token)
            .send()
            .await
            .map_err(|err| describe("cannot reach the control plane", err))?;
        if !response.status().is_success() {
            return Err(format!(
                "pending-removals returned {}",
                response.status().as_u16()
            ));
        }
        let body: PendingRemovalsDto = response
            .json()
            .await
            .map_err(|err| describe("cannot parse the pending list", err))?;
        Ok(body.device_ids)
    }

    async fn ack(&mut self, device_ids: &[String]) -> std::result::Result<(), String> {
        let response = self
            .http
            .post(self.url("pending-removals/ack"))
            .header(INTERNAL_TOKEN_HEADER, &self.internal_token)
            .json(&AckRemovalsRequest {
                device_ids: device_ids.to_vec(),
            })
            .send()
            .await
            .map_err(|err| describe("cannot reach the control plane", err))?;
        if !response.status().is_success() {
            return Err(format!("ack returned {}", response.status().as_u16()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// 起一个只说一句的 HTTP 服务：记录收到的请求原文，返回预设响应。
    async fn one_shot_server(
        status_line: &'static str,
        body: &'static str,
    ) -> (String, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let handle = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept");
            let mut raw = vec![0u8; 8192];
            let read = socket.read(&mut raw).await.expect("read");
            let request = String::from_utf8_lossy(&raw[..read]).to_string();
            let response = format!(
                "{status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            socket.write_all(response.as_bytes()).await.expect("write");
            request
        });
        (format!("http://{addr}"), handle)
    }

    #[tokio::test]
    async fn fetch_sends_the_internal_token_and_parses_the_list() {
        let (base, server) =
            one_shot_server("HTTP/1.1 200 OK", r#"{"device_ids":["dev_a","dev_b"]}"#).await;
        let mut source = HttpPendingSource::new(base, "secret-token").expect("source");

        let ids = source.fetch().await.expect("fetch");
        assert_eq!(ids, vec!["dev_a", "dev_b"]);

        let request = server.await.expect("server");
        assert!(
            request.starts_with("GET /internal/network/pending-removals "),
            "路径不对：{request}"
        );
        assert!(
            request
                .to_lowercase()
                .contains("x-er-internal-token: secret-token"),
            "必须带内部令牌：{request}"
        );
    }

    #[tokio::test]
    async fn ack_posts_the_device_ids() {
        let (base, server) = one_shot_server("HTTP/1.1 200 OK", r#"{"device_ids":[]}"#).await;
        let mut source = HttpPendingSource::new(base, "secret-token").expect("source");

        source.ack(&["dev_a".to_string()]).await.expect("ack");

        let request = server.await.expect("server");
        assert!(
            request.starts_with("POST /internal/network/pending-removals/ack "),
            "路径不对：{request}"
        );
        assert!(
            request.contains("\"device_ids\":[\"dev_a\"]"),
            "请求体要带设备 id：{request}"
        );
    }

    #[tokio::test]
    async fn a_rejected_token_surfaces_as_an_error() {
        let (base, _server) =
            one_shot_server("HTTP/1.1 403 Forbidden", r#"{"code":"AUTH_FORBIDDEN"}"#).await;
        let mut source = HttpPendingSource::new(base, "wrong").expect("source");
        let error = source.fetch().await.expect_err("must fail");
        assert!(error.contains("403"), "错误里要带状态码：{error}");
    }

    #[test]
    fn an_empty_token_is_rejected_before_any_request() {
        let error = match HttpPendingSource::new("http://127.0.0.1:9", "  ") {
            Ok(_) => panic!("空令牌必须被拒"),
            Err(error) => error,
        };
        assert_eq!(error.code, er_core::error::ErrorCode::ConfigMissing);
    }
}
