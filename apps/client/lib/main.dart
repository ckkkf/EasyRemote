// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import 'api/er_api.dart';
import 'pages/connect_flow.dart';
import 'pages/devices_page.dart';
import 'pages/diagnostics_page.dart';
import 'pages/history_page.dart';
import 'pages/login_page.dart';
import 'pages/settings_page.dart';
import 'state/session.dart';

/// 客户端版本：与 pubspec 的 `version` 保持一致（发版时一起改）。
const String kAppVersion = '0.1.0';

/// 控制面地址（P8-T9）：**不在源码里硬编码生产地址**。
///
/// 构建时注入：`flutter build --dart-define=ER_API_BASE=https://api.example.com`；
/// 未注入时落到本机开发地址。
const String kApiBase = String.fromEnvironment(
  'ER_API_BASE',
  defaultValue: 'http://127.0.0.1:8080',
);

void main() {
  final api = ErApi(baseUrl: kApiBase);
  runApp(EasyRemoteApp(
    session: SessionController(ErApiAdapter(api)),
    api: ErApiAdapter(api),
    // 连接页要的是「能发请求的 ErApi」，适配器不暴露这些方法，
    // 所以这里单独留一份原始实例。
    connectApi: api,
  ));
}

class EasyRemoteApp extends StatelessWidget {
  const EasyRemoteApp({
    super.key,
    required this.session,
    required this.api,
    required this.connectApi,
  });

  final SessionController session;
  final ClientApi api;

  /// 建会话用的原始客户端（连接页与 SessionDriver 用它）。
  final ErApi connectApi;

  /// 诊断页：只放**已经拿得到**的事实。
  ///
  /// 首帧里程碑与帧统计来自 Rust 侧的解码/渲染链路，Dart 层目前拿不到，
  /// 所以这里留空而不是编几个数字——空列表会显示「还没有连接过，暂无数据」。
  void _openDiagnostics(BuildContext context) {
    Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => DiagnosticsPage(
          data: DiagnosticsData(apiBase: kApiBase, signedIn: session.signedIn),
        ),
      ),
    );
  }

  /// 历史页：**从服务端拉**，重启不丢。
  ///
  /// 内存里那份（session.history）只记本机发起过的会话，重启就没了；
  /// 用户真正想知道的是「谁什么时候连过这台机器」，那只有服务端有。
  void _openHistory(BuildContext context) {
    session.refreshHistory();
    Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => AnimatedBuilder(
          animation: session,
          builder: (context, _) => HistoryPage(
            entries: session.serverHistory
                .map((entry) => HistoryEntry(
                      sessionId: entry.id,
                      deviceName: entry.controllerName.isEmpty
                          ? entry.id
                          : entry.controllerName,
                      state: entry.state,
                      startedAt: entry.createdAt,
                      pathKind: entry.pathKind,
                    ))
                .toList(),
          ),
        ),
      ),
    );
  }

  /// 设置页：暂停开关与退出登录都接真实状态。
  void _openSettings(BuildContext context) {
    Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => AnimatedBuilder(
          animation: session,
          builder: (context, _) => SettingsPage(
            apiBase: kApiBase,
            appVersion: kAppVersion,
            paused: session.paused,
            onTogglePause: (value) => session.setPaused(value),
            onSignOut: () {
              session.signOut();
              Navigator.of(context).pop();
            },
          ),
        ),
      ),
    );
  }

  /// 打开连接流程（连接页 → 连上后自动进远控页）。
  void _openConnect(BuildContext context, DeviceSummary device) {
    Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => ConnectFlow(api: connectApi, device: device),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'EasyRemote',
      theme: ThemeData(colorSchemeSeed: Colors.indigo, useMaterial3: true),
      home: AnimatedBuilder(
        animation: session,
        builder: (context, _) => session.signedIn
            ? DevicesPage(
                session: session,
                onOpenDevice: (device) => _openConnect(context, device),
                onOpenDiagnostics: () => _openDiagnostics(context),
                onOpenHistory: () => _openHistory(context),
                onOpenSettings: () => _openSettings(context),
              )
            : LoginPage(session: session, api: api),
      ),
    );
  }
}
