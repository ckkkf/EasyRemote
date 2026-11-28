# ADR-0006：本地密钥存储

* 状态：已接受（短期方案）
* 日期：2026-11-28

## 决策

V1 将设备令牌、刷新令牌与设备私钥保存在用户数据目录的 0600 文件中
（crates/er-crypto/src/secrets.rs），写入采用临时文件 + 原子重命名。

## 理由

* 跨平台密钥链（Keychain / Credential Manager / libsecret）需要额外依赖与用户交互，
  在协议与权限模型稳定前不引入；
* 0600 文件在单用户设备上提供基本隔离，且便于测试与故障排查（值不落日志）。

## 后续

* macOS：Security.framework Keychain；Windows：DPAPI/Credential Manager；
  Linux：Secret Service；移动端：Keystore/Keychain；
* 迁移时保留文件格式版本号，读取旧格式后写入新存储并擦除。

## 风险

* 同用户下的恶意进程可读取文件（与多数桌面应用同级别风险）；
* 备份工具可能复制该目录，需在运维文档中说明排除策略。
