// 历史页（P8-T3）：过去连接过的会话。
//
// 数据来自服务端会话列表（只读）；客户端不缓存会话内容，避免本地留痕。

// ignore: deprecated_member_use
import 'package:flutter/material.dart';

/// 一条历史记录。
class HistoryEntry {
  const HistoryEntry({
    required this.sessionId,
    required this.deviceName,
    required this.state,
    required this.startedAt,
    this.durationLabel,
    this.pathKind,
  });

  final String sessionId;
  final String deviceName;
  final String state;
  final DateTime startedAt;
  final String? durationLabel;

  /// 服务端上报的连接路径：`p2p`（直连）/ `relay`（中继）/ null（没上报）。
  ///
  /// 与远控页顶部那个徽标是同一份数据。历史里也要看得到——
  /// 「上周那次为什么那么卡」往往就是因为当时走了中继。
  final String? pathKind;

  /// 路径文案；null 表示没上报，不显示。
  String? get pathLabel {
    switch (pathKind) {
      case 'p2p':
        return '直连';
      case 'relay':
        return '中继';
      default:
        return null;
    }
  }

  String get stateLabel {
    switch (state) {
      case 'ended':
        return '已结束';
      case 'rejected':
        return '被拒绝';
      case 'expired':
        return '已过期';
      case 'active':
        return '进行中';
      case 'approved':
        return '已放行';
      default:
        return '等待中';
    }
  }
}

class HistoryPage extends StatelessWidget {
  const HistoryPage({super.key, required this.entries});

  final List<HistoryEntry> entries;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('历史')),
      body: entries.isEmpty
          ? const Center(child: Text('还没有连接记录'))
          : ListView.separated(
              itemCount: entries.length,
              separatorBuilder: (_, __) => const Divider(height: 1),
              itemBuilder: (context, index) {
                final entry = entries[index];
                return ListTile(
                  title: Text(entry.deviceName),
                  subtitle: Text(
                    '${entry.stateLabel} · ${_formatTime(entry.startedAt)}'
                    '${entry.durationLabel == null ? '' : ' · ${entry.durationLabel}'}'
                    '${entry.pathLabel == null ? '' : ' · ${entry.pathLabel}'}',
                  ),
                );
              },
            ),
    );
  }

  static String _formatTime(DateTime time) {
    String two(int value) => value.toString().padLeft(2, '0');
    return '${time.year}-${two(time.month)}-${two(time.day)} '
        '${two(time.hour)}:${two(time.minute)}';
  }
}
