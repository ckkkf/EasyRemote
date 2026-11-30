# 性能预算与测量方法（P8-T13）

> 预算写死在代码里：`er-client-api::perf::Budgets::default()` = 冷启动 **2000ms**、远控中内存 **300MB**、空闲 CPU **2%**。
> 判定器：`cargo run -p er-client-api --bin perfcheck -- <measurement.json>`（退出码 0 合格 / 1 超预算 / 2 输入错）。

## 1. 三个指标怎么测

### 冷启动（≤ 2000ms）

| 平台 | 方法 |
|---|---|
| macOS | `time open -a` 不可靠（只测到 LaunchServices 返回）。**推荐**：客户端自己在 main 里打两个时间戳（进程启动 → 首帧窗口可见）取差值 |
| Windows | 进程启动用 ETW；简单版轮询主窗口句柄出现 |
| Android | `adb shell am start -W` 输出的 `TotalTime` |

**为什么不用 `time` 命令**：它测的是「进程退出」或「启动器返回」，不是「用户看到界面」。

### 远控中内存（≤ 300MB）

| 平台 | 方法 |
|---|---|
| macOS | `ps -o rss= -p <pid>`（KB）；**必须在一帧 4K 画面解码稳定后 30 秒再取**，否则测的是空载 |
| Windows | `Get-Counter '\Process(easyremote)\Working Set'` |
| Android | `adb shell dumpsys meminfo <pkg>` 的 PSS |

### 空闲 CPU（< 2%）

| 平台 | 方法 |
|---|---|
| macOS | `ps -o %cpu= -p <pid>`，**连续采 10 次取中位数**；单次采样会被心跳尖峰污染 |
| Windows | `Get-Counter '\Process(easyremote)\% Processor Time'` |
| Android | `adb shell top -n 1 -b` 过滤包名 |

「空闲」定义：**已连接、画面静止、无输入**，持续 60 秒。

## 2. 一次完整测量

```bash
cat > /tmp/measurement.json <<'JSON'
{ "cold_start_ms": 1430, "memory_mb": 236.5, "idle_cpu_percent": 1.2 }
JSON
cargo run -q -p er-client-api --bin perfcheck -- /tmp/measurement.json
```

合格输出：

```
✅ 全部合格：冷启动 1430ms ≤ 2000ms，内存 236MB ≤ 300MB，空闲 CPU 1.2% < 2.0%
```

## 3. 现状

**没有实测数字**。客户端还不能出真实硬解画面（纹理插件待 Xcode），
「远控中」的内存与 CPU 无从测量。

**本文不填占位数字**：占位数字比没有更糟，它会让下一个人以为测过了。

条件满足后（G22 关闭）按 §2 跑一遍，把 JSON 与 `perfcheck` 输出一起贴进 `docs/reports/`。
