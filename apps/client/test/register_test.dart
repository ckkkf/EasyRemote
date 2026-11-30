// 注册表单（§11 第 1 条：新装客户端 → 注册 → 登录）。
//
// 以前登录页只有登录一种模式，用户根本没有注册入口。

import 'package:easyremote_client/pages/login_page.dart';
import 'package:easyremote_client/state/session.dart';
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

import 'pages_test.dart' show FakeApi;

void main() {
  testWidgets('切到注册模式会多出「显示名称」并换按钮文案', (tester) async {
    final api = FakeApi();
    final session = SessionController(api);
    await tester
        .pumpWidget(MaterialApp(home: LoginPage(session: session, api: api)));
    await tester.pump();

    expect(find.text('注册并登录'), findsNothing);
    expect(find.byKey(const Key('display-name')), findsNothing);

    await tester.tap(find.byKey(const Key('toggle-mode')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));

    expect(find.byKey(const Key('display-name')), findsOneWidget);
    expect(find.text('注册并登录'), findsOneWidget);
    expect(find.text('邮箱'), findsOneWidget, reason: '注册模式不再接受用户名');
  });

  testWidgets('注册成功后直接进入已登录状态', (tester) async {
    final api = FakeApi();
    final session = SessionController(api);
    await tester
        .pumpWidget(MaterialApp(home: LoginPage(session: session, api: api)));
    await tester.pump();
    await tester.tap(find.byKey(const Key('toggle-mode')));
    await tester.pump();

    await tester.enterText(find.byType(TextField).first, 'new@example.com');
    await tester.enterText(find.byKey(const Key('display-name')), '书房 Mac');
    await tester.enterText(find.byType(TextField).at(1), 'password-123');
    await tester.tap(find.byKey(const Key('submit')));
    await tester.pump();
    await tester.pump(const Duration(milliseconds: 100));

    expect(session.signedIn, isTrue);
    expect(api.lastRegisterEmail, 'new@example.com');
  });
}
