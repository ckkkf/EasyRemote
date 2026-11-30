// 设备列表 → 连接页 的接缝（P8-T3）。
//
// 这一层以前是断的：ListTile 没有 onTap，点设备什么都不会发生。
// 用 widget 测试钉住「点得到、且带的是这台设备」。

import 'package:easyremote_client/api/er_api.dart';
import 'package:easyremote_client/pages/devices_page.dart';
import 'package:easyremote_client/state/session.dart';
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'pages_test.dart' show FakeApi;

Future<SessionController> signedInSession(List<DeviceSummary> devices) async {
  final session = SessionController(FakeApi(devices: devices));
  await session.refreshDevices();
  return session;
}

DeviceSummary device(String id, String name, {bool revoked = false}) =>
    DeviceSummary(
      id: id,
      name: name,
      platform: 'macos',
      online: true,
      deviceCode: '123456789',
      policy: 'approval',
      revoked: revoked,
    );

void main() {
  testWidgets('点一台设备会把这台设备交给上层（不再是无反应）', (tester) async {
    final session = await signedInSession([device('dev_1', '书房 Mac')]);
    DeviceSummary? opened;

    await tester.pumpWidget(MaterialApp(
      home: DevicesPage(session: session, onOpenDevice: (d) => opened = d),
    ));
    await tester.pump();

    // 列表来自 session.devices，构造时已注入。
    await tester.tap(find.text('书房 Mac'));
    await tester.pump();

    expect(opened, isNotNull);
    expect(opened!.id, 'dev_1');
  });

  testWidgets('已撤销的设备点不动', (tester) async {
    final session = await signedInSession([
      device('dev_2', '旧设备', revoked: true),
    ]);
    var taps = 0;

    await tester.pumpWidget(MaterialApp(
      home: DevicesPage(session: session, onOpenDevice: (_) => taps++),
    ));
    await tester.pump();

    await tester.tap(find.text('旧设备'));
    await tester.pump();

    expect(taps, 0, reason: '撤销的设备不该能发起连接');
  });

  testWidgets('定时刷新：等 15 秒会再拉一次设备列表', (tester) async {
    final api = FakeApi(devices: [device('dev_1', '书房 Mac')]);
    final session = SessionController(api);
    await session.refreshDevices();
    final before = api.listCalls;

    await tester.pumpWidget(MaterialApp(home: DevicesPage(session: session)));
    await tester.pump();
    expect(api.listCalls, before, reason: '刚打开时不该额外拉一次');

    // 推过一个刷新周期。
    await tester.pump(const Duration(seconds: 15));
    await tester.pump(const Duration(milliseconds: 100));
    expect(api.listCalls, greaterThan(before), reason: '到周期必须真的去拉');

    // 让定时器停掉，避免测试结束时留下 pending timer。
    await tester.pumpWidget(const SizedBox());
  });

  testWidgets('下拉刷新会立刻拉一次（不用等 15 秒）', (tester) async {
    final api = FakeApi(devices: [device('dev_1', '书房 Mac')]);
    final session = SessionController(api);
    await session.refreshDevices();
    final before = api.listCalls;

    await tester.pumpWidget(MaterialApp(home: DevicesPage(session: session)));
    await tester.pump();

    await tester.fling(find.byType(ListView), const Offset(0, 300), 1000);
    await tester.pump();
    await tester.pump(const Duration(seconds: 1));

    expect(api.listCalls, greaterThan(before), reason: '下拉必须触发一次请求');
    await tester.pumpWidget(const SizedBox());
  });
}
