// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:easyremote_client/pages/history_page.dart';
import 'package:easyremote_client/pages/settings_page.dart';

void main() {
  testWidgets('设置页展示暂停开关与控制面地址', (tester) async {
    var paused = false;
    await tester.pumpWidget(MaterialApp(
      home: SettingsPage(
        apiBase: 'https://api.test',
        appVersion: '0.1.0',
        paused: paused,
        onTogglePause: (value) => paused = value,
      ),
    ));
    expect(find.byKey(const Key('api-base')), findsOneWidget);
    expect(find.text('https://api.test'), findsOneWidget);
    await tester.tap(find.byKey(const Key('pause-switch')));
    await tester.pump();
    expect(paused, isTrue);
  });

  testWidgets('设置页退出登录可点击', (tester) async {
    var signedOut = false;
    await tester.pumpWidget(MaterialApp(
      home: SettingsPage(
        apiBase: 'https://api.test',
        appVersion: '0.1.0',
        paused: true,
        onSignOut: () => signedOut = true,
      ),
    ));
    await tester.tap(find.text('退出登录'));
    expect(signedOut, isTrue);
  });

  testWidgets('历史页空态', (tester) async {
    await tester.pumpWidget(const MaterialApp(home: HistoryPage(entries: [])));
    expect(find.text('还没有连接记录'), findsOneWidget);
  });

  testWidgets('历史页展示状态、时间与时长', (tester) async {
    await tester.pumpWidget(MaterialApp(
      home: HistoryPage(entries: [
        HistoryEntry(
          sessionId: 'ses_1',
          deviceName: 'Mac Studio',
          state: 'ended',
          startedAt: DateTime(2026, 11, 29, 21, 5),
          durationLabel: '12 分钟',
        ),
        HistoryEntry(
          sessionId: 'ses_2',
          deviceName: 'Old PC',
          state: 'rejected',
          startedAt: DateTime(2026, 11, 28, 9, 30),
        ),
      ]),
    ));
    expect(find.text('Mac Studio'), findsOneWidget);
    expect(
        find.textContaining('已结束 · 2026-11-29 21:05 · 12 分钟'), findsOneWidget);
    expect(find.textContaining('被拒绝'), findsOneWidget);
  });
}
