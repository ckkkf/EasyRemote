//! 更新清单的规范串与灰度判定（P10-T6）。
//!
//! 放在 `er-proto` 的理由：**签名方（发布脚本）与验签方（客户端）必须用同一份拼串逻辑**，
//! 否则字段顺序或分隔符差一个字节，客户端就永远验不过。

/// 把字段拼进规范串：**每段前面带字节长度**。
///
/// 为什么不能直接 `format!("{a}|{b}")`：那样 `("a|b", "c")` 与 `("a", "b|c")`
/// 会拼出同一个串——攻击者把分隔符挪一个字段，签名照样成立。
/// 这和 2026-11-30 修过的「nonce 里的换行污染规范串」是同一类问题。
///
/// 带长度前缀后，字段内容里出现任何字符都不会改变解析边界。
fn push_field(out: &mut String, field: &str) {
    out.push('|');
    out.push_str(&field.len().to_string());
    out.push(':');
    out.push_str(field);
}

/// 规范串：`easyremote-update|<len>:platform|<len>:version|<len>:sha256|<len>:url`。
///
/// 注意：不含 `notes_url` 与 `available`——前者是展示用的，后者是服务端算的，
/// 都不该进签名范围（改了它们不该让签名失效）。
pub fn canonical(platform: &str, version: &str, sha256: &str, url: &str) -> String {
    let mut out = String::from("easyremote-update");
    for field in [platform, version, sha256, url] {
        push_field(&mut out, field);
    }
    out
}

/// 完整性清单的规范串：`easyremote-integrity|<len>:label|<len>:sha256`。
///
/// 与更新清单分开拼串：**两类清单不能互相顶替**，否则一份更新签名能被当成完整性证明。
pub fn canonical_integrity(label: &str, sha256: &str) -> String {
    let mut out = String::from("easyremote-integrity");
    for field in [label, sha256] {
        push_field(&mut out, field);
    }
    out
}

/// 灰度判定：设备 id 的稳定哈希落在 `percent` 内就算命中。
///
/// 用 FNV-1a 而不是随机数：同一台设备每次问都得到同一个答案。
pub fn in_rollout(device_id: &str, percent: u8) -> bool {
    if percent >= 100 {
        return true;
    }
    if percent == 0 {
        return false;
    }
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in device_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x1000_0000_01b3);
    }
    (hash % 100) < u64::from(percent)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 分隔符挪一个字段不能拼出同一个串（长度前缀的意义）。
    #[test]
    fn field_boundaries_cannot_be_shifted() {
        let left = canonical("a|b", "c", "dd", "https://x/y");
        let right = canonical("a", "b|c", "dd", "https://x/y");
        assert_ne!(
            left, right,
            "字段边界被挪动后规范串必须不同，否则签名可被复用"
        );

        let left_i = canonical_integrity("a|b", "cc");
        let right_i = canonical_integrity("a", "b|cc");
        assert_ne!(left_i, right_i);
    }

    /// 长度前缀要真的写进去（防止有人改回纯拼接）。
    #[test]
    fn canonical_carries_length_prefixes() {
        let text = canonical("macos", "1.2.3", "abc", "https://x/y");
        assert_eq!(
            text,
            "easyremote-update|5:macos|5:1.2.3|3:abc|11:https://x/y"
        );
    }

    #[test]
    fn canonical_is_stable() {
        assert_eq!(
            canonical("macos", "1.2.3", "abc", "https://x/y"),
            "easyremote-update|5:macos|5:1.2.3|3:abc|11:https://x/y"
        );
    }

    #[test]
    fn integrity_canonical_is_distinct_from_the_update_one() {
        let integrity = canonical_integrity("easyremote", "abc");
        let update = canonical("easyremote", "1.0.0", "abc", "https://x");
        assert_ne!(integrity, update);
        assert!(integrity.starts_with("easyremote-integrity|"));
    }

    #[test]
    fn rollout_is_deterministic_and_monotonic() {
        // 同一设备永远同一个答案。
        for device in ["dev_a", "dev_b", "dev_c"] {
            let first = in_rollout(device, 30);
            for _ in 0..5 {
                assert_eq!(in_rollout(device, 30), first);
            }
        }
        // 0% 全不进，100% 全进。
        assert!(!in_rollout("dev_a", 0));
        assert!(in_rollout("dev_a", 100));
        // 扩容只会增加命中，不会踢掉已命中的设备。
        for index in 0..200 {
            let device = format!("dev_{index}");
            if in_rollout(&device, 10) {
                assert!(in_rollout(&device, 20), "{device} must stay in");
            }
        }
    }
}
