import 'package:easyremote_client/pages/history_page.dart';
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  HistoryEntry entry({String? pathKind}) => HistoryEntry(
        sessionId: 'ses_1',
        deviceName: '办公室 Mac',
        state: 'ended',
        startedAt: DateTime(2026, 11, 30, 10, 0),
        pathKind: pathKind,
      );

  testWidgets('中继过的会话在历史里标出来', (tester) async {
    await tester.pumpWidget(MaterialApp(
      home: HistoryPage(entries: [entry(pathKind: 'relay')]),
    ));
    expect(find.textContaining('中继'), findsOneWidget,
        reason: '「上周那次为什么卡」往往就是因为走了中继');
  });

  testWidgets('直连的会话标「直连」', (tester) async {
    await tester.pumpWidget(MaterialApp(
      home: HistoryPage(entries: [entry(pathKind: 'p2p')]),
    ));
    expect(find.textContaining('直连'), findsOneWidget);
  });

  testWidgets('没上报路径时不显示，也不留一个空的分隔符', (tester) async {
    await tester.pumpWidget(MaterialApp(
      home: HistoryPage(entries: [entry()]),
    ));
    expect(find.textContaining('直连'), findsNothing);
    expect(find.textContaining('中继'), findsNothing);
    expect(find.textContaining(' ·  · '), findsNothing);
  });
}
