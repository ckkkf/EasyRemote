// 设置页（P8-T3）。
//
// 只放「用户真的会改」的东西：本地闸门开关、控制面地址（只读展示）、退出登录。

// ignore: deprecated_member_use
import 'package:flutter/material.dart';

class SettingsPage extends StatelessWidget {
  const SettingsPage({
    super.key,
    required this.apiBase,
    required this.appVersion,
    required this.paused,
    this.onTogglePause,
    this.onSignOut,
  });

  final String apiBase;
  final String appVersion;
  final bool paused;
  final void Function(bool)? onTogglePause;
  final void Function()? onSignOut;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(title: const Text('设置')),
      body: ListView(
        children: [
          SwitchListTile(
            key: const Key('pause-switch'),
            title: const Text('暂停接受远控'),
            subtitle: const Text('开启后任何入站连接都会被本机拒绝'),
            value: paused,
            onChanged: onTogglePause,
          ),
          const Divider(),
          ListTile(
            title: const Text('控制面地址'),
            subtitle: Text(apiBase, key: const Key('api-base')),
            trailing: const Icon(Icons.lock_outline),
          ),
          ListTile(
            title: const Text('版本'),
            subtitle: Text(appVersion),
          ),
          const Divider(),
          ListTile(
            title: const Text('退出登录'),
            textColor: Theme.of(context).colorScheme.error,
            onTap: onSignOut,
          ),
        ],
      ),
    );
  }
}
