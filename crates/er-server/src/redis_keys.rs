//! Redis 键注册表（R9）。
//!
//! 所有键前缀、TTL 与拼装函数集中在这里，业务代码不允许自己拼字符串。
//! 命名规范：`er:<域>:<子域>:<id>`。

use std::time::Duration;

/// 全局前缀；改它等于让所有旧键失效，只在破坏性升级时改。
pub const PREFIX: &str = "er";

/// 设备在线状态：`er:presence:device:<device_id>`。
pub const PRESENCE_DEVICE: &str = "er:presence:device";
/// 账号在线设备集合：`er:presence:user:<user_id>`（Set）。
pub const PRESENCE_USER: &str = "er:presence:user";
/// 跨副本信令频道：`er:signal:device:<device_id>`。
pub const SIGNAL_DEVICE: &str = "er:signal:device";
/// 订阅用的通配形式。`hub.rs` 以前直接写 `"er:signal:device:*"`——
/// 前缀在常量里、通配在别处，改前缀就会漏改这一处（R9）。
pub const SIGNAL_DEVICE_PATTERN: &str = "er:signal:device:*";
/// 登录限流：IP 维度。
pub const RATELIMIT_LOGIN_IP: &str = "er:ratelimit:login:ip";
/// 登录限流：账号维度。
pub const RATELIMIT_LOGIN_ACCOUNT: &str = "er:ratelimit:login:account";
/// 图形验证码下发限流：IP 维度。
pub const RATELIMIT_CAPTCHA_IP: &str = "er:ratelimit:captcha:ip";
/// 设备码查询限流。
pub const RATELIMIT_DEVICE_CODE: &str = "er:ratelimit:device-code";
/// 图形验证码：`er:captcha:<captcha_id>`。
pub const CAPTCHA: &str = "er:captcha";
/// 配对 PIN：`er:pin:<device_id>`。
pub const DEVICE_PIN: &str = "er:pin";
/// 维护任务选主锁。
pub const LOCK_MAINTENANCE: &str = "er:lock:maintenance";
/// bootstrap 配置缓存。
pub const BOOTSTRAP_CACHE: &str = "er:bootstrap";

/// 图形验证码 TTL（需求：120s，一次性）。
pub const TTL_CAPTCHA: Duration = Duration::from_secs(120);
/// 配对 PIN TTL（需求：120s，一次性）。
pub const TTL_PIN: Duration = Duration::from_secs(120);
/// presence 心跳续期窗口；超过即视为离线。
pub const TTL_PRESENCE: Duration = Duration::from_secs(45);
/// 维护任务锁的持有时长。
///
/// 必须短于扫描周期（30s）：这样每个周期锁都已过期，其他副本有机会接手；
/// 又足够长，覆盖一次扫描的耗时。
pub const TTL_MAINTENANCE_LOCK: Duration = Duration::from_secs(20);
/// 登录限流窗口。
pub const TTL_RATELIMIT: Duration = Duration::from_secs(60);

pub fn presence_device(device_id: &str) -> String {
    format!("{PRESENCE_DEVICE}:{device_id}")
}

pub fn presence_user(user_id: &str) -> String {
    format!("{PRESENCE_USER}:{user_id}")
}

pub fn signal_device(device_id: &str) -> String {
    format!("{SIGNAL_DEVICE}:{device_id}")
}

pub fn captcha(captcha_id: &str) -> String {
    format!("{CAPTCHA}:{captcha_id}")
}

pub fn device_pin(device_id: &str) -> String {
    format!("{DEVICE_PIN}:{device_id}")
}

pub fn ratelimit_login_ip(ip: &str) -> String {
    format!("{RATELIMIT_LOGIN_IP}:{ip}")
}

pub fn ratelimit_login_account(account: &str) -> String {
    format!("{RATELIMIT_LOGIN_ACCOUNT}:{account}")
}

pub fn ratelimit_captcha_ip(ip: &str) -> String {
    format!("{RATELIMIT_CAPTCHA_IP}:{ip}")
}

/// 待移出网络的设备集合（P3-T7 标记，P5 消费后清除）。
pub const NETWORK_PENDING_REMOVAL: &str = "er:network:pending-removal";
/// 待移出标记的保留时长：给 P5 足够时间消费，又不会永久堆积。
pub const TTL_PENDING_REMOVAL: Duration = Duration::from_secs(7 * 24 * 3600);

pub fn network_pending_removal() -> String {
    NETWORK_PENDING_REMOVAL.to_string()
}

/// 请求签名 nonce 去重：`er:nonce:<device_id>:<nonce>`。
pub const NONCE: &str = "er:nonce";

pub fn signature_nonce(device_id: &str, nonce: &str) -> String {
    format!("{NONCE}:{device_id}:{nonce}")
}

/// 运行期开关（P10-T2）：`er:config:<name>`，值 "1"/"0"。
///
/// 与配置的区别：配置改要重启，开关改立即生效（运营一键全关）。
pub fn config_switch(name: &str) -> String {
    format!("er:config:{name}")
}

/// 会话级数据通道密钥：`er:data:<session>`（P9-T1/T2）。
///
/// 被控端用它验签数据令牌；控制器从服务端拿到签名令牌。密钥本身只发给被控端。
pub fn data_secret(session_id: &str) -> String {
    format!("er:data:{session_id}")
}

/// 一次性建连参数：`er:connect:<session>:<device>`（P4-T5，取一次即焚）。
pub fn connect_params(session_id: &str, device_id: &str) -> String {
    format!("er:connect:{session_id}:{device_id}")
}

/// 会话连接验证码的失败计数：`er:ratelimit:verify:<session>`。
pub fn ratelimit_session_verify(session_id: &str) -> String {
    format!("er:ratelimit:verify:{session_id}")
}

pub fn ratelimit_device_code(code: &str) -> String {
    format!("{RATELIMIT_DEVICE_CODE}:{code}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_share_the_prefix_and_carry_the_id() {
        assert!(presence_device("dev_1").starts_with("er:"));
        assert!(presence_device("dev_1").ends_with(":dev_1"));
        assert!(signal_device("dev_1").contains("signal"));
        assert!(captcha("c1").starts_with("er:captcha:"));
        assert!(device_pin("dev_1").starts_with("er:pin:"));
        assert!(ratelimit_login_ip("1.2.3.4").starts_with("er:ratelimit:login:ip:"));
        assert!(ratelimit_device_code("123456789").ends_with(":123456789"));
    }

    #[test]
    fn every_ttl_is_finite_and_short() {
        // R9：除明确持久化的键外，TTL 必须有限；这里全部是短状态。
        for ttl in [
            TTL_CAPTCHA,
            TTL_PIN,
            TTL_PRESENCE,
            TTL_MAINTENANCE_LOCK,
            TTL_RATELIMIT,
        ] {
            assert!(
                ttl.as_secs() > 0 && ttl.as_secs() <= 300,
                "ttl {ttl:?} out of range"
            );
        }
    }

    #[test]
    fn constants_are_namespaced() {
        for key in [
            PRESENCE_DEVICE,
            PRESENCE_USER,
            SIGNAL_DEVICE,
            RATELIMIT_LOGIN_IP,
            RATELIMIT_LOGIN_ACCOUNT,
            RATELIMIT_CAPTCHA_IP,
            RATELIMIT_DEVICE_CODE,
            CAPTCHA,
            DEVICE_PIN,
            LOCK_MAINTENANCE,
            BOOTSTRAP_CACHE,
        ] {
            assert!(
                key.starts_with(PREFIX),
                "key {key} must start with {PREFIX}"
            );
        }
    }
}
