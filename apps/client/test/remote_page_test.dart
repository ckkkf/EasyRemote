// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:easyremote_client/pages/remote_page.dart';

void main() {
  testWidgets('没有纹理时显示等待首帧而不是黑屏', (tester) async {
    await tester.pumpWidget(const MaterialApp(home: RemotePage()));
    expect(find.byKey(const Key('remote-waiting')), findsOneWidget);
    expect(find.text('等待首帧…'), findsOneWidget);
  });

  testWidgets('统计浮层默认隐藏，点按钮才显示', (tester) async {
    await tester.pumpWidget(
      const MaterialApp(
        home: RemotePage(
            stats: RemoteStats(fps: 60, latencyMs: 18, droppedFrames: 2)),
      ),
    );
    expect(find.byKey(const Key('remote-stats')), findsNothing);
    await tester.tap(find.byKey(const Key('toggle-stats')));
    await tester.pump();
    expect(find.byKey(const Key('remote-stats')), findsOneWidget);
    expect(find.textContaining('60 fps'), findsOneWidget);
    expect(find.textContaining('18 ms'), findsOneWidget);
    expect(find.textContaining('丢帧 2'), findsOneWidget);
  });

  testWidgets('全屏按钮会切换并回调', (tester) async {
    final states = <bool>[];
    await tester.pumpWidget(
      MaterialApp(home: RemotePage(onToggleFullscreen: states.add)),
    );
    await tester.tap(find.byKey(const Key('toggle-fullscreen')));
    await tester.pump();
    expect(states, [true]);
    await tester.tap(find.byKey(const Key('toggle-fullscreen')));
    await tester.pump();
    expect(states, [true, false]);
  });

  testWidgets('有「结束会话」按钮，点了会回调（远控页不能是死胡同）', (tester) async {
    var exits = 0;
    await tester.pumpWidget(
      MaterialApp(home: RemotePage(onExit: () => exits++)),
    );
    await tester.pump();

    await tester.tap(find.byKey(const Key('end-session')));
    await tester.pump();
    expect(exits, 1);
  });

  testWidgets('输入通道没接通时给出可见提示，而不是静默吞掉事件', (tester) async {
    await tester.pumpWidget(const MaterialApp(home: RemotePage()));
    await tester.pump();
    expect(find.byKey(const Key('input-not-wired')), findsOneWidget);
  });

  testWidgets('接上输入回调后不再显示那条提示', (tester) async {
    await tester.pumpWidget(
      MaterialApp(home: RemotePage(onInput: (_) {})),
    );
    await tester.pump();
    expect(find.byKey(const Key('input-not-wired')), findsNothing);
  });
  test('输入事件携带坐标与类型', () {
    const input = RemoteInput(kind: 'move', x: 12, y: 34);
    expect(input.toString(), contains('move'));
    expect(input.toString(), contains('12.0'));
  });

  testWidgets('中继连接会显示「中继」标签', (tester) async {
    await tester.pumpWidget(const MaterialApp(
      home: RemotePage(textureId: 1, stats: RemoteStats(pathKind: 'relay')),
    ));
    expect(find.byKey(const Key('remote-path')), findsOneWidget);
    expect(find.text('中继'), findsOneWidget);
  });

  testWidgets('直连连接会显示「直连」标签', (tester) async {
    await tester.pumpWidget(const MaterialApp(
      home: RemotePage(textureId: 1, stats: RemoteStats(pathKind: 'p2p')),
    ));
    expect(find.text('直连'), findsOneWidget);
  });

  testWidgets('还没上报路径时不显示标签', (tester) async {
    await tester.pumpWidget(const MaterialApp(
      home: RemotePage(textureId: 1),
    ));
    expect(find.byKey(const Key('remote-path')), findsNothing,
        reason: '不知道就说不知道，别显示一个猜的');
  });
}
