// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:easyremote_client/pages/diagnostics_page.dart';

void main() {
  testWidgets('没有连接过时显示空态', (tester) async {
    const data = DiagnosticsData(apiBase: 'https://api.test', signedIn: true);
    await tester
        .pumpWidget(const MaterialApp(home: DiagnosticsPage(data: data)));
    expect(find.text('还没有连接过，暂无数据'), findsOneWidget);
    expect(find.byKey(const Key('first-frame-total')), findsNothing);
  });

  testWidgets('有里程碑时显示首帧总耗时与丢帧率', (tester) async {
    const data = DiagnosticsData(
      apiBase: 'https://api.test',
      signedIn: true,
      milestones: [
        MilestoneView(label: 'connected', milliseconds: 320),
        MilestoneView(label: 'first_render', milliseconds: 700),
      ],
      decodedFrames: 90,
      droppedFrames: 10,
      jitterMs: 12.5,
      permissionSummary: '屏幕录制已授权',
    );
    await tester
        .pumpWidget(const MaterialApp(home: DiagnosticsPage(data: data)));
    expect(find.text('首帧总计 700 ms'), findsOneWidget);
    expect(find.text('10.0%'), findsOneWidget);
    expect(find.text('12.5 ms'), findsOneWidget);
    expect(find.text('屏幕录制已授权'), findsOneWidget);
  });
}
