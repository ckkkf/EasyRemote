// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:easyremote_client/pages/permissions_page.dart';

void main() {
  testWidgets('权限齐全时显示就绪', (tester) async {
    const snapshot = PermissionSnapshot(
      screenRecording: AccessStatus.granted,
      accessibility: AccessStatus.granted,
    );
    await tester.pumpWidget(
        const MaterialApp(home: PermissionsPage(snapshot: snapshot)));
    expect(find.byKey(const Key('permissions-ok')), findsOneWidget);
    expect(find.byKey(const Key('permissions-missing')), findsNothing);
  });

  testWidgets('缺屏幕录制时给出对应设置路径', (tester) async {
    const snapshot = PermissionSnapshot(
      screenRecording: AccessStatus.denied,
      accessibility: AccessStatus.granted,
    );
    await tester.pumpWidget(
        const MaterialApp(home: PermissionsPage(snapshot: snapshot)));
    expect(find.byKey(const Key('permissions-missing')), findsOneWidget);
    expect(find.text('开启「屏幕录制」权限'), findsOneWidget);
    expect(find.textContaining('ER-5001'), findsOneWidget);
    expect(find.text('开启「辅助功能」权限'), findsNothing);
  });

  testWidgets('两项都缺时两条引导都在', (tester) async {
    const snapshot = PermissionSnapshot(
      screenRecording: AccessStatus.denied,
      accessibility: AccessStatus.denied,
    );
    await tester.pumpWidget(
        const MaterialApp(home: PermissionsPage(snapshot: snapshot)));
    expect(find.text('开启「屏幕录制」权限'), findsOneWidget);
    expect(find.text('开启「辅助功能」权限'), findsOneWidget);
  });

  testWidgets('unknown 不算缺失', (tester) async {
    const snapshot = PermissionSnapshot(
      screenRecording: AccessStatus.unknown,
      accessibility: AccessStatus.unknown,
    );
    expect(snapshot.hasMissing, isFalse);
    expect(snapshot.canHost, isTrue);
  });
}
