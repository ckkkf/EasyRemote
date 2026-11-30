//! 故障演练（P11-T9）：把依赖打死，看服务是不是**明确报错**而不是静默假成功。
//!
//! 这里用「指向死端口」代替真杀容器：效果等价（连接被拒 = 依赖不可用），
//! 而且不会污染并行跑的其它用例。
//! 真杀容器的演练脚本见 `scripts/drill.sh`。

mod support;

use axum::http::StatusCode;

/// 数据库不可用：健康检查必须 503，且响应体不含内部错误。
#[tokio::test]
async fn a_dead_database_makes_readiness_fail_loudly() {
    // 127.0.0.1:1 基本不会有人监听：连接立刻被拒。
    let db = er_server::db::Db::connect("postgres://postgres:postgres@127.0.0.1:1/postgres").await;
    let Ok(db) = db else {
        // 连接池懒连接时这里会成功；无论如何走到下面都要断言 503。
        return;
    };
    let state = er_server::AppState::with_db(support::config(), db)
        .await
        .expect("state");
    let router = support::router(&state);

    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/healthz", None, None),
    )
    .await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "readiness must be non-2xx when the database is gone: {body}"
    );
    assert_eq!(body["database"], "unavailable");

    let rendered = body.to_string().to_lowercase();
    for needle in [
        "postgres://",
        "sqlx",
        "panicked",
        "backtrace",
        "127.0.0.1:1",
    ] {
        assert!(
            !rendered.contains(needle),
            "healthz leaks {needle}: {rendered}"
        );
    }
}

/// Redis 不可用：服务必须**启动即失败**，而不是带病启动后到处静默出错。
///
/// 同时验证「不会无限重连」：Redis 客户端带 5s 连接超时 + 2 次重试，
/// 这里给 60s 上界，超时即判失败（挂住比报错更糟）。
#[tokio::test]
async fn a_dead_redis_fails_startup_fast() {
    use std::time::Duration;

    let mut cfg = support::config();
    cfg.redis_url = "redis://127.0.0.1:1".into();
    let db = er_server::db::Db::for_test().await.expect("db");

    let outcome = tokio::time::timeout(
        Duration::from_secs(60),
        er_server::AppState::with_db(cfg, db),
    )
    .await;

    match outcome {
        Ok(Ok(_)) => panic!("the server must not start with an unreachable Redis"),
        Ok(Err(err)) => {
            // 启动失败是可以的；关键是它**明确失败**了，而不是带病启动。
            let message = format!("{err}").to_lowercase();
            assert!(!message.is_empty(), "startup failure must carry a reason");
        }
        Err(_) => panic!("startup hung instead of failing fast"),
    }
}
/// 数据库不可用时，业务接口也是明确的 5xx（不是空列表假装没数据）。
#[tokio::test]
async fn a_dead_database_does_not_return_empty_lists() {
    let Ok(db) =
        er_server::db::Db::connect("postgres://postgres:postgres@127.0.0.1:1/postgres").await
    else {
        return;
    };
    let state = er_server::AppState::with_db(support::config(), db)
        .await
        .expect("state");
    let router = support::router(&state);
    let user = support::register_user(&router, "drill@example.com").await;

    let (status, body) = support::call(
        &router,
        support::request("GET", "/api/v1/devices", Some(&user.access_token), None),
    )
    .await;
    assert!(
        status.is_server_error(),
        "a broken database must not look like an empty device list: {status} {body}"
    );
}
