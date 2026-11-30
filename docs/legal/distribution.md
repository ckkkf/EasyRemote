# 分发与许可证义务（G21）

> 核实基准：2026-11-29 工作树。
> 本文件回答一个问题：**我们把 EasyRemote 发出去的时候，必须一起给出去什么。**

## 0. 一页结论

| 组件 | 许可证 | 我们怎么用 | 分发义务 |
|---|---|---|---|
| 我们自己的代码（`crates/`、`apps/`） | Apache-2.0 | 原创 | 附 LICENSE 与 NOTICE |
| EasyTier | Apache-2.0 | 以子进程方式随包分发 | 附其 LICENSE，保留版权声明 |
| Sunshine | **GPLv3** | 以子进程方式随包分发（含我们改的补丁） | **必须提供对应源码**（见 §2） |
| moonlight-common-c | GPLv3 | **静态链接**进 `er-stream` | 整个 `er-stream` 视为衍生作品，按 GPLv3 分发 |
| 其它 Rust 依赖 | MIT / Apache-2.0 为主 | 静态链接 | 附第三方许可证清单（`cargo about`） |

**结论**：因为 `moonlight-common-c` 是静态链接的 GPLv3 代码，**包含 `er-stream` 的客户端二进制必须整体按 GPLv3 提供源码**。这是硬约束，不是选项。

## 1. 哪些补丁必须开源

| 补丁 | 目标 | 是否必须开源 |
|---|---|---|
| `third_party/patches/0001-config-injection.patch` | Sunshine | **是**（修改 GPLv3 程序） |
| `third_party/patches/0003-no-public-exposure.patch` | Sunshine | **是** |
| 我们对 `moonlight-common-c` 的任何改动 | 静态链接库 | **是** |
| `crates/er-stream`（FFI 绑定层） | 衍生作品 | **是** |
| `crates/er-server`、`er-core`、Flutter UI | 独立程序（进程边界清晰） | 否，可保持 Apache-2.0 |

## 2. 分发时必须提供什么

发布包（每个平台的安装包）旁边必须同时提供：

1. **源码压缩包**：与二进制**完全对应**的提交（tag 名与版本号一致），含：
   - 我们仓库的全部源码（含 `third_party/patches/`）；
   - 构建脚本（`scripts/build_sunshine.sh`）与依赖锁定（`Cargo.lock`、`pubspec.lock`）；
   - Sunshine 与 moonlight-common-c 的**原始源码 + 应用的补丁**（或已打过补丁的树）。
2. **构建说明**：从源码复现同一二进制的步骤（工具链版本、环境变量、编译参数）。
3. **许可证全文**：GPLv3、Apache-2.0、第三方清单。
4. **书面要约**：如果源码不随包放置，必须提供**有效期不少于三年**的书面要约，承诺按成本价提供源码。

## 3. 客户端与服务的边界

服务端（`er-server`）与客户端通过 **HTTP/WS 协议**通信，不链接 GPL 代码，因此：

- 服务端可闭源或按 Apache-2.0 分发；
- **但客户端二进制里含有 GPLv3 代码**，客户端必须开源（含 Flutter UI，因为它与 GPL 代码同进程/同链接单元）。

如果未来要把客户端 UI 闭源，唯一合规路径是：把 `er-stream`（含 moonlight-common-c）拆成**独立进程**，通过本地 socket/IPC 通信——这时才构成"聚合"而非"衍生"。这是架构决策，不是法务技巧，需要 ADR。

## 4. 内部自检清单（发版前）

**能自动化的已经自动化**：`./scripts/check-distribution.sh` 覆盖下表前四项，
并已接进 `scripts/verify-all.sh` 与 CI。剩下两条只能人工确认。

| # | 条目 | 谁来查 |
|---|---|---|
| 1 | 补丁能应用到 vendored 上游（`git apply --check --directory=third_party/Sunshine`） | 脚本 ✅ |
| 2 | 许可证（`LICENSE`）、第三方清单（`third_party/VERSIONS.md`）、本文档存在 | 脚本 ✅ |
| 3 | 产物里的二进制都能追溯到 `third_party` 源码 | 脚本 ✅ |
| 4 | 产物只链接系统库（`--with-binaries <目录>` 时用 `otool -L` 抽查） | 脚本 ✅ |
| 5 | 发布 tag 与源码包一致（`git archive` 出的包能编译） | **人工** |
| 6 | 源码包里有构建说明，且别人能照着编出来 | **人工** |
| 7 | 三年书面要约（若未随包提供源码） | **人工** |

```bash
./scripts/check-distribution.sh                      # 自动化四项
./scripts/check-distribution.sh --with-binaries dist # 加上动态库抽查
```

## 5. 已知缺口

- **G28**：`third_party/Sunshine` 当前是预编译二进制路径（`bundled_binary()`），还没切到源码构建。切过去之前，"提供对应源码"这一条**做不到**——因为我们的二进制不是从仓库里的源码构建的。这是 P6 Gate 的一部分。
- **G21**：本文件是义务清单，不构成法务意见；正式发布前需要法务复核。
