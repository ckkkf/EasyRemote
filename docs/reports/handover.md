# 交接：这台机器上还能做什么

> 写于 2026-11-30。上一份交接在 `development-master-plan.md` 的变更日志里，
> 这一份只讲**当前状态**与**下一步该动哪里**。数字全部是现跑出来的，不是回忆。

## 1. 现状（一条命令可复现）

```bash
./scripts/verify-all.sh        # 26 项全绿
./scripts/smoke-server.sh      # 真二进制冒烟，exit 0
python3 scripts/plan_progress.py
```

| 项 | 数字 |
|---|---|
| 任务 | **126 / 140**（90%） |
| Rust 测试 | 900 条 / 74 个测试二进制 |
| Web 测试 | 84 条 |
| Flutter 测试 | 80 条 |
| 闸门脚本 | 15 个（`check-*` + `guard-*`） |
| 缺口表 | 40 条 G（缺口）+ 23 条 N（已关闭的旧账） |

## 2. 剩下 13 个任务需要什么

**没有一个是「能做但没做」**，全部卡在环境：

| 需要什么 | 解锁哪些 |
|---|---|
| Xcode（完整版，不只是 Command Line Tools） | P8-T2 纹理插件、P8-T4 托盘渲染、P8-T10 macOS 打包 |
| Windows SDK | P7-T2 的 D3D11VA 后端、P10-T7 Authenticode |
| Android NDK + 一台安卓机 | P7-T2 的 MediaCodec、P8-T12 闭环、P10-T7 keystore |
| 代码签名证书 | P10-T7、P8-T10 |
| 第二台机器 + 真实网络 | P5-T9、P11-T2/T3/T4/T8、P8-T13 |
| 真实客户端 + 240fps 相机 | P11-T3 glass-to-glass |

## 3. 这台机器能做的部分，做完了什么

### 3.1 十六道闸门（`verify-all.sh` 里 20 个 `check` 调用）

| 守什么 | 脚本 |
|---|---|
| 端点清单（方法+路径逐对） | `check-routes-doc.sh` |
| 鉴权矩阵（方法+形状逐对） | `check-auth-matrix.sh` |
| 错误码三方一致 + 重试表 + `detail` 白名单 | `check-error-codes.sh` |
| 审计动作（注册表 ↔ 文档 ↔ 调用点） | `check-audit-actions.sh` |
| Redis 键前缀 | `check-redis-keys.sh` |
| doctor 检查项 | `check-doctor-checks.sh` |
| 文档结构（断号/超列/死链） | `check-doc-structure.sh` |
| 验收报告完整性 | `check-acceptance.sh` |
| i18n 两份对齐 | `check-i18n.sh` |
| legacy 边界 | `check-legacy.sh` |
| 产物二进制可追溯 | `check_bundled_binaries.sh` |
| 发版清单 | `check-distribution.sh` |
| 测试文件被编译 | `check-test-modules.sh` |
| TODO 带编号 | `check-todos.sh` |
| 测试依赖起着 | `check-test-deps.sh` |
| 测试残留 schema | `guard-test-schemas.sh` |

**每一道都验过「能红」**——用具体破坏方式试过，记录在 `audits.md` §二·七。

### 3.2 挖出并修掉的真问题（挑大的）

| 问题 | 后果 | 状态 |
|---|---|---|
| 未知 `/api/*` 返回 200（SPA 回退接住） | 端点存不存在判不出来 | 已修（ER-9009） |
| 16 个审计动作是裸字符串 | 改名字会漏、文档列不全 | 已修（32 条全部注册） |
| Web 错误码表缺 8 个、多留 1 个已删的 | 8 个码显示兜底文案 | 已修（77×3 一致） |
| Dart 重试表缺 1005 | 限流时不给重试按钮 | 已修 |
| `ErrorCode::retry_after()` 零调用 | 13 个可重试码不带等待建议 | 已接线 |
| Web 完全不读 `retry_after` | 前端永远只说「请稍后再试」 | 已修 |
| 浏览器主控端无画面 | 用户看到「已连接」却没画面 | 记 G40 + 界面直说 |
| 撤销设备不吊销 Sunshine 证书 | 被撤销的主控端仍能直连主机 | 记 G41 + 运维文档 |

### 3.3 新增文档

| 文档 | 作用 |
|---|---|
| `docs/operations/revoke-device.md` | 撤销设备**做了什么、没做什么**、四步处置清单 |
| `docs/reports/audits.md` §二·七 / 二·八 / 二·九 | 闸门审计、文档与代码不符 13 处、8 组「同一事实多副本」 |
| `docs/architecture/server-architecture.md` §4.3 | 错误响应体与 `detail` 契约 |

## 4. 下一步该动哪里（按性价比）

1. **G41**：`er-hostd` 加「移除已配对客户端」——需要先存 Sunshine 返回的 client uuid，
   Sunshine 没有批量 unpair。这是唯一一条「被撤销还能连」的路。
2. **G37**：撤销后自动轮换网络密钥（`POST /networks/rotate` 已有），或给 EasyTier 打 ACL 补丁。
3. **G40**：浏览器侧 WebCodecs 解码 + canvas 上屏。服务端那条路已经通了。
4. **G39**：`er-sunshine::LocalGate::admit` 只有测试在调——「一键暂停/本地二次确认」实际没发生。
5. **G36**：客户端没有更新检查流程（`verify_update_manifest` 没人调）。

## 5. 别踩的坑（这次踩过的）

| 坑 | 症状 | 正确做法 |
|---|---|---|
| 管道吞退出码 | `bash x.sh \| tail` 之后看 `$?` 是 `tail` 的 | 不接管道，`>/dev/null 2>&1; echo $?` |
| 注释骗过闸门 | `// mod tests;` 也算「已声明」 | 匹配前先剥 `//` 与 `/* */` |
| 整个文件里 grep | 被同文件的其他表命中 | 先取到**集合块**再比 |
| 多段检查不传退出码 | 前面失败、后面成功 → 整体 exit 0 | 每段 `fail=1`，末尾 `exit "$fail"` |
| 表格里写裸竖线 | 那一行渲染散掉 | 写成 `\|`，或改用文字描述 |
| 用「注释掉」验证用例能红 | 编译失败，什么也没证明 | 改成「永不匹配的条件」，保持能编译 |
| 环境没起来当成代码坏了 | 13 个用例报 `cannot open database` | 先跑 `check-test-deps.sh` |

## 6. 交接前最后一句话

**90% 不等于「快完了」。** 剩下 10% 每一项都需要这台机器没有的东西；
而已经做完的 90%，是靠「每条断言都对过代码」而不是「看起来写完了」得来的——
`audits.md` 里 13 处「文档与代码不符」就是证据：那些地方**曾经看起来都写完了**。
