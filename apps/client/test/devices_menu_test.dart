// 设备页右上角菜单的三个入口（诊断 / 历史 / 设置）。
//
// 以前这三页在 lib/ 里从没被实例化——用户没有任何入口。
// 这里只验「点得到、带的是对的回调」；页面内容各自有测试。

import 'package:easyremote_client/pages/devices_page.dart';
import 'package:easyremote_client/state/session.dart';
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'pages_test.dart' show FakeApi;

Future<SessionController> emptySession() async {
  final session = SessionController(FakeApi());
  await session.refreshDevices();
  return session;
}

void main() {
  testWidgets('菜单里三项都能点，各自触发对应回调', (tester) async {
    final session = await emptySession();
    var diagnostics = 0;
    var history = 0;
    var settings = 0;

    await tester.pumpWidget(MaterialApp(
      home: DevicesPage(
        session: session,
        onOpenDiagnostics: () => diagnostics++,
        onOpenHistory: () => history++,
        onOpenSettings: () => settings++,
      ),
    ));
    await tester.pump();

    Future<void> pick(String label) async {
      await tester.tap(find.byKey(const Key('devices-menu')));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      await tester.tap(find.text(label).last);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
    }

    await pick('诊断');
    await pick('历史');
    await pick('设置');

    expect(diagnostics, 1);
    expect(history, 1);
    expect(settings, 1);
  });
}
