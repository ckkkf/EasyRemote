// 权限引导页（P8-T7）。
//
// 探测结果由宿主（Rust 侧 `er-sunshine::permissions`）通过桥接层传进来；
// 页面只负责：展示缺什么、给出系统设置路径、缺权限时灰化相关功能。
//
// **现状（2026-11-30）**：这个页面**从来没有被实例化过**，也没有任何地方
// 给它提供 `PermissionSnapshot`——探测侧的 `er-client-api::permission_snapshot`
// 同样没有调用方（见 main-chain.md 的「造好了但还没接线」）。
//
// 原因是范围问题：Flutter 客户端目前只做**主控端**，而屏幕录制/辅助功能是
// **被控端**的权限。等 Flutter 侧支持被控（或桥接层把宿主状态传进来）再接。
// 页面本身与 7 条用例都是好的，缺的只是上游数据。

// ignore: deprecated_member_use
import 'package:flutter/material.dart';

/// 一项权限的状态（与 Rust 侧 Access 枚举一一对应）。
enum AccessStatus { granted, denied, unknown }

/// 引导步骤。
class GuidanceStep {
  const GuidanceStep({required this.title, required this.detail});

  final String title;
  final String detail;
}

/// 权限快照。
class PermissionSnapshot {
  const PermissionSnapshot({
    required this.screenRecording,
    required this.accessibility,
  });

  final AccessStatus screenRecording;
  final AccessStatus accessibility;

  /// 有没有**明确**缺失的权限（unknown 不算缺失，与 Rust 侧一致）。
  bool get hasMissing =>
      screenRecording == AccessStatus.denied ||
      accessibility == AccessStatus.denied;

  /// 能否开始被控（缺权限就不该显示「已连接」）。
  bool get canHost => !hasMissing;

  /// 引导步骤：只列缺失项。
  List<GuidanceStep> get steps {
    final steps = <GuidanceStep>[];
    if (screenRecording == AccessStatus.denied) {
      steps.add(const GuidanceStep(
        title: '开启「屏幕录制」权限',
        detail: '系统设置 → 隐私与安全性 → 屏幕录制 → 勾选 EasyRemote，然后重新打开应用',
      ));
    }
    if (accessibility == AccessStatus.denied) {
      steps.add(const GuidanceStep(
        title: '开启「辅助功能」权限',
        detail: '系统设置 → 隐私与安全性 → 辅助功能 → 勾选 EasyRemote（用于键鼠注入）',
      ));
    }
    return steps;
  }
}

class PermissionsPage extends StatelessWidget {
  const PermissionsPage({super.key, required this.snapshot, this.onRecheck});

  final PermissionSnapshot snapshot;
  final void Function()? onRecheck;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Scaffold(
      appBar: AppBar(
        title: const Text('权限检查'),
        actions: [
          IconButton(
            tooltip: '重新检查',
            onPressed: onRecheck,
            icon: const Icon(Icons.refresh),
          ),
        ],
      ),
      body: ListView(
        padding: const EdgeInsets.all(24),
        children: [
          if (!snapshot.hasMissing)
            Text(
              '权限齐全，可以开始被控',
              key: const Key('permissions-ok'),
              style: theme.textTheme.titleMedium,
            )
          else ...[
            Text(
              '缺少必要权限，被控功能已停用',
              key: const Key('permissions-missing'),
              style: theme.textTheme.titleMedium
                  ?.copyWith(color: theme.colorScheme.error),
            ),
            const SizedBox(height: 8),
            Text(
              '在授予权限前，连接会立刻失败并报 ER-5001——我们不会显示「已连接」再让你看黑屏。',
              style: theme.textTheme.bodySmall,
            ),
            const SizedBox(height: 16),
            for (final step in snapshot.steps)
              Card(
                child: ListTile(
                  leading: const Icon(Icons.settings),
                  title: Text(step.title),
                  subtitle: Text(step.detail),
                ),
              ),
          ],
          const SizedBox(height: 24),
          FilledButton(
            onPressed: snapshot.canHost ? null : onRecheck,
            child: Text(snapshot.canHost ? '已就绪' : '我已完成设置，重新检查'),
          ),
        ],
      ),
    );
  }
}
