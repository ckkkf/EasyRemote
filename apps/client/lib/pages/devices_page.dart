// 设备列表页（P8-T3）：在线状态、设备码、连接策略。
//
// 列表只展示服务端给的事实；「能不能连」由策略字段决定，不在客户端猜。

import 'dart:async';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import '../api/er_api.dart';
import '../state/session.dart';

class DevicesPage extends StatefulWidget {
  const DevicesPage({
    super.key,
    required this.session,
    this.onOpenDevice,
    this.onOpenDiagnostics,
    this.onOpenHistory,
    this.onOpenSettings,
  });

  final SessionController session;

  /// 点一台设备时调用。页面本身不做导航——谁来「打开连接页」由上层决定，
  /// 这样这一页能在 widget 测试里直接验证「点得到」。
  final void Function(DeviceSummary device)? onOpenDevice;

  /// 右上角菜单的三个入口。同样只上报，不做导航。
  final void Function()? onOpenDiagnostics;
  final void Function()? onOpenHistory;
  final void Function()? onOpenSettings;

  @override
  State<DevicesPage> createState() => _DevicesPageState();
}

class _DevicesPageState extends State<DevicesPage> {
  /// 在线状态是服务端算的，客户端不轮询就永远是打开页面那一刻的快照。
  /// 15 秒与 Web 控制台保持一致。
  static const Duration _refreshInterval = Duration(seconds: 15);
  Timer? _refresher;

  @override
  void initState() {
    super.initState();
    _refresher = Timer.periodic(_refreshInterval, (_) => _refreshQuietly());
  }

  @override
  void dispose() {
    _refresher?.cancel();
    super.dispose();
  }

  /// 静默刷新：正在加载时跳过（不叠请求），失败由 session 自己写进 error。
  void _refreshQuietly() {
    if (widget.session.loading) return;
    widget.session.refreshDevices();
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: widget.session,
      builder: (context, _) {
        final error = widget.session.error;
        return Scaffold(
          appBar: AppBar(
            title: const Text('我的设备'),
            actions: [
              IconButton(
                tooltip: '刷新',
                onPressed: widget.session.loading
                    ? null
                    : widget.session.refreshDevices,
                icon: const Icon(Icons.refresh),
              ),
              PopupMenuButton<String>(
                key: const Key('devices-menu'),
                tooltip: '更多',
                onSelected: (value) {
                  switch (value) {
                    case 'diagnostics':
                      widget.onOpenDiagnostics?.call();
                    case 'history':
                      widget.onOpenHistory?.call();
                    case 'settings':
                      widget.onOpenSettings?.call();
                  }
                },
                itemBuilder: (context) => const [
                  PopupMenuItem(value: 'diagnostics', child: Text('诊断')),
                  PopupMenuItem(value: 'history', child: Text('历史')),
                  PopupMenuItem(value: 'settings', child: Text('设置')),
                ],
              ),
            ],
          ),
          body: Column(
            children: [
              if (widget.session.loading) const LinearProgressIndicator(),
              if (error != null)
                Padding(
                  padding: const EdgeInsets.all(16),
                  child: Text(
                    error.text,
                    key: const Key('devices-error'),
                    style:
                        TextStyle(color: Theme.of(context).colorScheme.error),
                  ),
                ),
              Expanded(
                // 下拉刷新：手机上最自然的手势。定时刷新是 15 秒一次，
                // 但用户想立刻看最新状态时不该等那 15 秒。
                child: RefreshIndicator(
                  onRefresh: widget.session.refreshDevices,
                  child: widget.session.devices.isEmpty
                      ? ListView(
                          // 空态也要能下拉：用 ListView 包一层而不是 Center，
                          // 否则 RefreshIndicator 收不到滚动手势。
                          physics: const AlwaysScrollableScrollPhysics(),
                          children: const [
                            SizedBox(height: 120),
                            Center(
                              child: Text('还没有设备：在被控端登录后会自动出现在这里'),
                            ),
                          ],
                        )
                      : ListView.separated(
                          physics: const AlwaysScrollableScrollPhysics(),
                          itemCount: widget.session.devices.length,
                          separatorBuilder: (_, __) => const Divider(height: 1),
                          itemBuilder: (context, index) {
                            final device = widget.session.devices[index];
                            return ListTile(
                              key: Key('device-${device.id}'),
                              onTap: device.revoked
                                  ? null
                                  : () => widget.onOpenDevice?.call(device),
                              leading: Icon(_icon(device.platform)),
                              title: Text(device.name),
                              subtitle: Text(
                                '${device.statusLabel} · 设备码 ${device.deviceCode}'
                                '${device.lastSeenLabel == null ? '' : ' · ${device.lastSeenLabel}'}',
                              ),
                              trailing: device.revoked
                                  ? const Icon(Icons.block)
                                  : const Icon(Icons.chevron_right),
                            );
                          },
                        ),
                ),
              ),
            ],
          ),
        );
      },
    );
  }

  static IconData _icon(String platform) {
    switch (platform) {
      case 'macos':
        return Icons.laptop_mac;
      case 'windows':
        return Icons.desktop_windows;
      case 'android':
        return Icons.phone_android;
      default:
        return Icons.devices;
    }
  }
}
