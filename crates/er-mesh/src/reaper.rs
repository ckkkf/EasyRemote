//! 「待移出虚拟网」队列的消费流程（G37）。
//!
//! 服务端在撤销设备时把设备写进 Redis 集合并开了两个接口：
//! `GET /internal/network/pending-removals` 取清单、`POST …/ack` 确认已移出。
//! **但仓库里没有消费者**——所以「撤销 → 移出网络」这一步实际不会发生。
//!
//! 这个模块把**流程**（取 → 移除 → 部分确认）与**传输**（HTTP）分开：
//! 传输侧需要 reqwest，而 `er-mesh` 刻意不引 HTTP 依赖；
//! 流程本身用一个 trait 注入，这样能完全离线测试。
//!
//! 关键语义：**只 ack 真的移出成功的设备**。
//! 全部 ack 的话，一次瞬时失败就会让那台设备永远留在网络里——
//! 撤销是安全操作，宁可下次重试，也不能假装做完了。

// 契约在 er-proto：实现方（控制面客户端）与调用方（网格控制器）都不该互相依赖。
pub use er_proto::reaper::{PeerRemover, PendingSource};

/// 一次清扫的结果。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SweepOutcome {
    /// 已移出并已确认的设备。
    pub removed: Vec<String>,
    /// 移出失败、**留在队列里等下次重试**的设备与原因。
    pub failed: Vec<(String, String)>,
}

impl SweepOutcome {
    /// 这次有没有真的干活。
    pub fn did_work(&self) -> bool {
        !self.removed.is_empty()
    }
}

/// 扫一遍队列：取清单 → 逐台移除 → **只确认成功的那些**。
///
/// 取清单失败直接返回 `Err`（此时什么都没做，队列原样保留）；
/// 单台移除失败不影响其他设备，失败项留在队列里下次再来。
pub async fn sweep<S, R>(source: &mut S, remover: &mut R) -> Result<SweepOutcome, String>
where
    S: PendingSource,
    R: PeerRemover,
{
    let pending = source.fetch().await?;
    if pending.is_empty() {
        return Ok(SweepOutcome::default());
    }

    let mut outcome = SweepOutcome::default();
    for device_id in pending {
        match remover.remove(&device_id).await {
            Ok(()) => outcome.removed.push(device_id),
            Err(reason) => outcome.failed.push((device_id, reason)),
        }
    }

    // 只 ack 成功的：失败的留在队列里，下一轮还会被取到。
    if !outcome.removed.is_empty() {
        source.ack(&outcome.removed).await?;
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FakeSource {
        pending: Result<Vec<String>, String>,
        acked: Vec<Vec<String>>,
    }

    impl FakeSource {
        fn with(pending: Vec<String>) -> Self {
            Self {
                pending: Ok(pending),
                acked: Vec::new(),
            }
        }
    }

    impl PendingSource for FakeSource {
        async fn fetch(&mut self) -> Result<Vec<String>, String> {
            self.pending.clone()
        }
        async fn ack(&mut self, device_ids: &[String]) -> Result<(), String> {
            self.acked.push(device_ids.to_vec());
            Ok(())
        }
    }

    /// 按 id 决定成功还是失败，用来测「部分失败」这条路径。
    struct FakeRemover {
        failing: Vec<&'static str>,
        seen: Vec<String>,
    }

    impl PeerRemover for FakeRemover {
        async fn remove(&mut self, device_id: &str) -> Result<(), String> {
            self.seen.push(device_id.to_string());
            if self.failing.contains(&device_id) {
                Err(format!("cannot drop {device_id}"))
            } else {
                Ok(())
            }
        }
    }

    #[tokio::test]
    async fn an_empty_queue_does_nothing_and_acks_nothing() {
        let mut source = FakeSource::with(Vec::new());
        let mut remover = FakeRemover {
            failing: vec![],
            seen: vec![],
        };
        let outcome = sweep(&mut source, &mut remover).await.expect("sweep");
        assert_eq!(outcome, SweepOutcome::default());
        assert!(!outcome.did_work());
        assert!(source.acked.is_empty(), "空队列不该发 ack");
        assert!(remover.seen.is_empty(), "空队列不该调 remover");
    }

    #[tokio::test]
    async fn every_successful_removal_is_acked() {
        let mut source = FakeSource::with(vec!["dev_a".into(), "dev_b".into()]);
        let mut remover = FakeRemover {
            failing: vec![],
            seen: vec![],
        };
        let outcome = sweep(&mut source, &mut remover).await.expect("sweep");
        assert_eq!(outcome.removed, vec!["dev_a", "dev_b"]);
        assert!(outcome.failed.is_empty());
        assert_eq!(
            source.acked,
            vec![vec!["dev_a".to_string(), "dev_b".to_string()]]
        );
    }

    /// 这条是这个模块存在的理由：**部分失败不能被 ack 掉**。
    #[tokio::test]
    async fn a_failed_removal_stays_in_the_queue() {
        let mut source = FakeSource::with(vec!["dev_a".into(), "dev_b".into()]);
        let mut remover = FakeRemover {
            failing: vec!["dev_b"],
            seen: vec![],
        };
        let outcome = sweep(&mut source, &mut remover).await.expect("sweep");

        assert_eq!(outcome.removed, vec!["dev_a"]);
        assert_eq!(outcome.failed.len(), 1);
        assert_eq!(outcome.failed[0].0, "dev_b");
        assert!(
            outcome.failed[0].1.contains("dev_b"),
            "失败原因要带上是哪台：{:?}",
            outcome.failed[0].1
        );

        // 只 ack 了成功的那个——dev_b 还留在队列里等下次。
        assert_eq!(source.acked, vec![vec!["dev_a".to_string()]]);
    }

    #[tokio::test]
    async fn a_fetch_failure_means_no_side_effects() {
        struct FailingSource;
        impl PendingSource for FailingSource {
            async fn fetch(&mut self) -> Result<Vec<String>, String> {
                Err("control plane unreachable".into())
            }
            async fn ack(&mut self, _: &[String]) -> Result<(), String> {
                panic!("fetch 失败时不该 ack")
            }
        }
        let mut source = FailingSource;
        let mut remover = FakeRemover {
            failing: vec![],
            seen: vec![],
        };
        assert!(sweep(&mut source, &mut remover).await.is_err());
        assert!(remover.seen.is_empty(), "取清单失败时不该动网络");
    }

    #[tokio::test]
    async fn all_failing_removals_skip_the_ack_call_entirely() {
        let mut source = FakeSource::with(vec!["dev_a".into()]);
        let mut remover = FakeRemover {
            failing: vec!["dev_a"],
            seen: vec![],
        };
        let outcome = sweep(&mut source, &mut remover).await.expect("sweep");
        assert!(outcome.removed.is_empty());
        assert!(!outcome.did_work());
        assert!(source.acked.is_empty(), "一台都没移出时不该发空 ack");
    }
}
