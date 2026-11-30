//! easyremote-server entry point.

use er_core::error::{EasyRemoteError, ErrorCode};
use er_server::config::ServerConfig;
use er_server::{app, db, redis_keys, service, util, AppState};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

fn parse_config_path() -> Result<String, EasyRemoteError> {
    let mut args = std::env::args().skip(1);
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config" | "-c" => {
                path = Some(args.next().ok_or_else(|| {
                    EasyRemoteError::new(ErrorCode::ConfigMissing, "--config requires a path")
                })?);
            }
            "--help" | "-h" => {
                println!("usage: easyremote-server --config <path>");
                std::process::exit(0);
            }
            other => {
                return Err(EasyRemoteError::new(
                    ErrorCode::ConfigInvalid,
                    format!("unknown argument: {other}"),
                )
                .with_detail("usage: easyremote-server --config <path>"));
            }
        }
    }
    path.ok_or_else(|| {
        EasyRemoteError::new(
            ErrorCode::ConfigMissing,
            "usage: easyremote-server --config <path>",
        )
    })
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received");
}

fn spawn_maintenance(state: AppState) {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(30));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ticker.tick().await;
        loop {
            ticker.tick().await;
            // 选主（ADR-0011）：锁 TTL 短于扫描周期，保证每个周期只有拿到锁的副本执行，
            // 且下一周期锁已过期，其他副本有机会接手。
            let leader = match state
                .redis
                .acquire_lock(
                    redis_keys::LOCK_MAINTENANCE,
                    redis_keys::TTL_MAINTENANCE_LOCK,
                )
                .await
            {
                Ok(acquired) => acquired,
                Err(err) => {
                    tracing::warn!(error = %err.message, "maintenance lock unavailable");
                    false
                }
            };
            if !leader {
                continue;
            }
            let now = util::now_ms();
            match service::expire_sessions(&state, now).await {
                Ok(0) => {}
                Ok(count) => tracing::info!(count, "sessions expired"),
                Err(err) => tracing::error!(error = %err, "session expiry sweep failed"),
            }
            if let Err(err) = db::prune_refresh_tokens(state.db.pool(), now).await {
                tracing::warn!(error = %err, "pruning refresh tokens failed");
            }
            if let Err(err) = db::prune_pairings(state.db.pool(), now).await {
                tracing::warn!(error = %err, "pruning pairings failed");
            }
        }
    });
}

async fn run() -> Result<(), EasyRemoteError> {
    let path = parse_config_path()?;
    let config = ServerConfig::load(&path)?;
    er_core::logging::init(&config.log_level, config.log_json)?;
    let bind = config.bind_addr()?;
    let state = AppState::new(config).await?;
    if state.relay.is_some() {
        tracing::warn!(
            "built-in UDP relay is ENABLED (legacy): the product path is the EasyTier relay; \
             set relay_enabled=false unless you are running local self-tests"
        );
    }
    if let Some(relay) = state.relay.clone() {
        tokio::spawn(Arc::clone(&relay).run());
        let _cleanup = relay.spawn_cleanup();
    }
    spawn_maintenance(state.clone());
    let listener = tokio::net::TcpListener::bind(bind).await.map_err(|err| {
        EasyRemoteError::new(
            ErrorCode::ConfigInvalid,
            format!("cannot bind {bind}: {err}"),
        )
    })?;
    let local = listener.local_addr().map_err(|err| {
        EasyRemoteError::new(ErrorCode::InternalError, "cannot read listener address")
            .with_detail(err.to_string())
    })?;
    tracing::info!(
        listen = %local,
        database = state.db.location(),
        relay = state.relay_endpoint().as_deref().unwrap_or("disabled"),
        "easyremote-server started"
    );
    axum::serve(listener, app(state))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalError, "http server failed")
                .with_detail(err.to_string())
        })?;
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("easyremote-server: {err}");
            ExitCode::FAILURE
        }
    }
}
