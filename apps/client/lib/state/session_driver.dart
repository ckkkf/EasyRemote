// 会话驱动（P8-T3）：把 [ConnectMachine] 的状态推进接到 [ErApi] 的调用上。
//
// 为什么单独一层：`ConnectMachine` 是纯状态机（无 IO、可单测），页面只做展示。
// 谁来「点了按钮就发请求、请求回来就推进状态」——就是这一层。
// 放在这里而不是页面里，是因为它要能脱离 Widget 测。

import '../api/er_api.dart';
import '../api/errors.dart';
import 'connect_machine.dart';

class SessionDriver {
  SessionDriver({required this.api, required this.machine});

  final ErApi api;
  final ConnectMachine machine;

  /// 「开始连接」：建会话并按返回状态推进。
  ///
  /// 允许从 **idle 或可重试的 failed** 发起：只认 idle 的话，
  /// 失败之后那个「重试」按钮点了不会有任何请求——和没接线一样。
  Future<void> connect(String deviceId) async {
    final startable = machine.phase == ConnectPhase.idle || machine.canRetry;
    if (!startable) return;
    machine.start();
    try {
      final session = await api.createSession(deviceId: deviceId);
      machine.onCreated(sessionId: session.id, state: session.state);
    } on UserFacingError catch (error) {
      machine.onError(error);
    }
  }

  /// 「提交连接码」：校验通过后按返回状态推进。
  Future<void> submitPassword(String code) async {
    final sessionId = machine.sessionId;
    if (sessionId == null) return;
    try {
      final session = await api.verifySessionCode(sessionId, code);
      machine.onServerState(session.state);
    } on UserFacingError catch (error) {
      machine.onError(error);
    }
  }

  /// 等批准期间轮询一次（调用方按自己的节奏触发，不在这里开定时器）。
  Future<void> poll() async {
    final sessionId = machine.sessionId;
    if (sessionId == null) return;
    try {
      final session = await api.getSession(sessionId);
      machine.onPathKind(session.pathKind);
      machine.onServerState(session.state);
    } on UserFacingError catch (error) {
      machine.onError(error);
    }
  }

  /// 取消/离开：能结束就结束，结束失败也不阻塞界面退出。
  Future<void> cancel() async {
    final sessionId = machine.sessionId;
    machine.cancel();
    if (sessionId == null) return;
    try {
      await api.endSession(sessionId);
    } on UserFacingError {
      // 用户已经点了取消，这里再弹错误没有意义。
    }
  }
}
