// 诊断页（P8-T3）：把「慢在哪」摊开给用户看。
//
// 数据全部由宿主（Rust 侧）注入：首帧里程碑来自 `er-stream::FirstFrameTracker`，
// 帧统计来自 `FrameStats`，权限来自 `permissions::probe`。页面不做任何测量。

// ignore: deprecated_member_use
import 'package:flutter/material.dart';

/// 首帧链路的一个里程碑（毫秒，从点击算起）。
class MilestoneView {
  const MilestoneView({required this.label, required this.milliseconds});

  final String label;
  final int milliseconds;
}

/// 诊断页数据。
class DiagnosticsData {
  const DiagnosticsData({
    required this.apiBase,
    required this.signedIn,
    this.milestones = const [],
    this.decodedFrames = 0,
    this.droppedFrames = 0,
    this.jitterMs = 0,
    this.permissionSummary = '未知',
  });

  final String apiBase;
  final bool signedIn;
  final List<MilestoneView> milestones;
  final int decodedFrames;
  final int droppedFrames;
  final double jitterMs;
  final String permissionSummary;

  /// 丢帧率（没有帧时为 0）。
  double get dropRatio {
    final total = decodedFrames + droppedFrames;
    if (total == 0) return 0;
    return droppedFrames / total;
  }

  /// 首帧总耗时（最后一个里程碑）。
  int? get firstFrameMs =>
      milestones.isEmpty ? null : milestones.last.milliseconds;
}

class DiagnosticsPage extends StatelessWidget {
  const DiagnosticsPage({super.key, required this.data});

  final DiagnosticsData data;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return Scaffold(
      appBar: AppBar(title: const Text('诊断')),
      body: ListView(
        padding: const EdgeInsets.all(24),
        children: [
          _row('控制面', data.apiBase),
          _row('登录状态', data.signedIn ? '已登录' : '未登录'),
          _row('权限', data.permissionSummary),
          const Divider(height: 32),
          Text('首帧链路', style: theme.textTheme.titleMedium),
          const SizedBox(height: 8),
          if (data.milestones.isEmpty)
            const Text('还没有连接过，暂无数据')
          else
            for (final milestone in data.milestones)
              _row(milestone.label, '${milestone.milliseconds} ms'),
          if (data.firstFrameMs != null)
            Padding(
              padding: const EdgeInsets.only(top: 8),
              child: Text(
                '首帧总计 ${data.firstFrameMs} ms',
                key: const Key('first-frame-total'),
                style: theme.textTheme.titleSmall,
              ),
            ),
          const Divider(height: 32),
          Text('帧统计', style: theme.textTheme.titleMedium),
          const SizedBox(height: 8),
          _row('已解码', '${data.decodedFrames}'),
          _row('丢帧', '${data.droppedFrames}'),
          _row('丢帧率', '${(data.dropRatio * 100).toStringAsFixed(1)}%'),
          _row('抖动', '${data.jitterMs.toStringAsFixed(1)} ms'),
        ],
      ),
    );
  }

  Widget _row(String label, String value) {
    return Padding(
      padding: const EdgeInsets.symmetric(vertical: 4),
      child: Row(
        mainAxisAlignment: MainAxisAlignment.spaceBetween,
        children: [
          Text(label),
          Text(value,
              style: const TextStyle(
                  fontFeatures: [FontFeature.tabularFigures()])),
        ],
      ),
    );
  }
}
