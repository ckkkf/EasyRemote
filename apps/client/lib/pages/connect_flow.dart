// 连接流程（P8-T3）：连接页 + 会话驱动 + 「连上之后进远控页」的跳转。
//
// 为什么单独一个 widget：这三件事以前分散在三处（页面、驱动、main），
// 结果是谁都没接上——点设备没反应、连上之后也不跳转。
// 放在一起之后，一条 widget 测试就能验完整条链路。

// ignore: deprecated_member_use
import 'dart:async';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import '../api/er_api.dart';
import '../state/connect_machine.dart';
import '../state/session_driver.dart';
import 'connect_page.dart';
import 'remote_page.dart';

class ConnectFlow extends StatefulWidget {
  const ConnectFlow({super.key, required this.api, required this.device});

  final ErApi api;
  final DeviceSummary device;

  @override
  State<ConnectFlow> createState() => _ConnectFlowState();
}

class _ConnectFlowState extends State<ConnectFlow> {
  late final ConnectMachine _machine;
  late final SessionDriver _driver;
  Timer? _poller;
  bool _polling = false;

  /// 轮询间隔。2 秒是权衡：被控端点了同意之后用户最多多等 2 秒，
  /// 而一个等批准的会话每分钟只打 30 次接口。
  static const Duration _pollInterval = Duration(seconds: 2);

  @override
  void initState() {
    super.initState();
    _machine = ConnectMachine(policy: widget.device.policy);
    _driver = SessionDriver(api: widget.api, machine: _machine);
    _machine.addListener(_onPhaseChanged);
    // Flutter 客户端没有信令通道，**服务端不会主动告诉我们会话状态变了**。
    // 不轮询的话，被控端点了同意，这边界面会永远停在「等待对方同意」。
    _poller = Timer.periodic(_pollInterval, (_) => _pollOnce());
  }

  @override
  void dispose() {
    _poller?.cancel();
    _machine.removeListener(_onPhaseChanged);
    _machine.dispose();
    super.dispose();
  }

  /// 只在「等服务端状态」的阶段轮询。
  ///
  /// idle 还没发起、needsPassword 在等用户输入、failed/ended 是终态——
  /// 这几种情况打接口都是白打。_polling 防重入：上一次请求还没回来就跳过。
  Future<void> _pollOnce() async {
    if (_polling) return;
    switch (_machine.phase) {
      case ConnectPhase.creating:
      case ConnectPhase.waitingApproval:
      case ConnectPhase.approved:
        break;
      case ConnectPhase.idle:
      case ConnectPhase.needsPassword:
      case ConnectPhase.active:
      case ConnectPhase.failed:
      case ConnectPhase.ended:
        return;
    }
    _polling = true;
    try {
      await _driver.poll();
    } finally {
      _polling = false;
    }
  }

  /// 会话一变成 active 就换成远控页。
  ///
  /// 用 pushReplacement 而不是 push：连接页在这一步之后没有返回价值，
  /// 留在栈里只会让「返回」把用户带回一个已结束的会话。
  void _onPhaseChanged() {
    if (_machine.phase != ConnectPhase.active) return;
    if (!mounted) return;
    Navigator.of(context).pushReplacement(
      MaterialPageRoute<void>(
        builder: (_) => RemotePage(
          // 把服务端上报的连接路径带进远控页：中继还是直连，用户看得出来。
          stats: RemoteStats(pathKind: _machine.pathKind),
          // 远控页的「结束会话」：先结束会话（失败也不拦人），再退回上一页。
          onExit: () async {
            await _driver.cancel();
            if (mounted) Navigator.of(context).pop();
          },
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: _machine,
      builder: (context, _) => ConnectPage(
        machine: _machine,
        onConnect: () => _driver.connect(widget.device.id),
        onSubmitPassword: _driver.submitPassword,
        onCancel: _driver.cancel,
      ),
    );
  }
}
