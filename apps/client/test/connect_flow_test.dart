// 连接流程的端到端接缝：点「开始连接」→ 会话 active → **真的跳到远控页**。
//
// 以前这条链是断的：连接页在栈里等到 active 也不会跳转，
// 用户看到「已连接」却永远停在连接页。

import 'dart:convert';

import 'package:easyremote_client/api/er_api.dart';
import 'package:easyremote_client/pages/connect_flow.dart';
import 'package:easyremote_client/pages/remote_page.dart';
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';

DeviceSummary device({String policy = 'approval'}) => DeviceSummary(
      id: 'dev_host',
      name: '书房 Mac',
      platform: 'macos',
      online: true,
      deviceCode: '123456789',
      policy: policy,
      revoked: false,
    );

void main() {
  testWidgets('会话变成 active 后跳到远控页', (tester) async {
    final client = MockClient((request) async {
      expect(request.url.path, '/api/v1/sessions');
      return http.Response(
        jsonEncode({'id': 'sess_1', 'state': 'active'}),
        200,
        headers: {'content-type': 'application/json'},
      );
    });
    final api = ErApi(baseUrl: 'https://control.test', client: client);

    await tester.pumpWidget(MaterialApp(
      home: ConnectFlow(api: api, device: device()),
    ));
    await tester.pump();

    // 还在连接页。
    expect(find.text('开始连接'), findsOneWidget);
    expect(find.byType(RemotePage), findsNothing);

    await tester.tap(find.text('开始连接'));
    // 连接页在 creating/approved 阶段有转圈动画（永不静止），
    // 所以这里不能 pumpAndSettle，只能按固定步进推。
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));
    await tester.pump(const Duration(milliseconds: 300));

    expect(find.byType(RemotePage), findsOneWidget);
    expect(find.text('开始连接'), findsNothing, reason: '连接页应被替换掉，不是压在栈上');
  });

  testWidgets('会话停在 pending 时留在连接页等批准', (tester) async {
    final client = MockClient((request) async {
      return http.Response(
        jsonEncode({'id': 'sess_2', 'state': 'pending'}),
        200,
        headers: {'content-type': 'application/json'},
      );
    });
    final api = ErApi(baseUrl: 'https://control.test', client: client);

    await tester.pumpWidget(MaterialApp(
      home: ConnectFlow(api: api, device: device()),
    ));
    await tester.pump();
    await tester.tap(find.text('开始连接'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 300));

    expect(find.byType(RemotePage), findsNothing);
    // 状态机自己会给出「等对方同意」这类文案。
    expect(find.byKey(const Key('connect-label')), findsOneWidget);
  });

  testWidgets('等批准期间会轮询：被控端同意后状态会推进', (tester) async {
    var gets = 0;
    final client = MockClient((request) async {
      if (request.method == 'POST') {
        return http.Response(
          jsonEncode({'id': 'sess_poll', 'state': 'pending'}),
          200,
          headers: {'content-type': 'application/json'},
        );
      }
      gets++;
      return http.Response(
        jsonEncode({'id': 'sess_poll', 'state': 'approved'}),
        200,
        headers: {'content-type': 'application/json'},
      );
    });
    final api = ErApi(baseUrl: 'https://control.test', client: client);

    await tester.pumpWidget(MaterialApp(
      home: ConnectFlow(api: api, device: device()),
    ));
    await tester.pump();
    await tester.tap(find.text('开始连接'));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 50));

    expect(gets, 0, reason: '刚建完会话还没到轮询周期');

    await tester.pump(const Duration(seconds: 2));
    await tester.pump(const Duration(milliseconds: 100));
    expect(gets, greaterThanOrEqualTo(1), reason: '必须真的去问服务端');
  });

  testWidgets('终态之后不再轮询（省掉无意义的请求）', (tester) async {
    var gets = 0;
    final client = MockClient((request) async {
      if (request.method == 'POST') {
        return http.Response(
          jsonEncode({'id': 'sess_end', 'state': 'pending'}),
          200,
          headers: {'content-type': 'application/json'},
        );
      }
      gets++;
      return http.Response(
        jsonEncode({'id': 'sess_end', 'state': 'ended'}),
        200,
        headers: {'content-type': 'application/json'},
      );
    });
    final api = ErApi(baseUrl: 'https://control.test', client: client);

    await tester.pumpWidget(MaterialApp(
      home: ConnectFlow(api: api, device: device()),
    ));
    await tester.pump();
    await tester.tap(find.text('开始连接'));
    await tester.pump();
    await tester.pump(const Duration(seconds: 2));
    await tester.pump(const Duration(milliseconds: 100));
    final afterTerminal = gets;

    await tester.pump(const Duration(seconds: 6));
    expect(gets, afterTerminal, reason: '终态之后不该继续轮询');
  });
}
