// 连接状态机（P8-T3）：三种连接方式共用一个状态机。
//
// 服务端是权威：这里只反映服务端会话状态 + 本地交互（输入连接码、取消）。
// 三种方式的差别只在「从 creating 出来落到哪」：
//   approval   → waitingApproval（等被控端点同意）
//   password   → needsPassword（要输入连接码）
//   unattended → approved（直接放行）

// ignore: deprecated_member_use
import 'package:flutter/foundation.dart';

import '../api/errors.dart';

/// 连接阶段。
enum ConnectPhase {
  idle,
  creating,
  waitingApproval,
  needsPassword,
  approved,
  active,
  failed,
  ended,
}

/// 连接状态机。
class ConnectMachine extends ChangeNotifier {
  ConnectMachine({required this.policy});

  /// 被控端策略：approval / password / unattended。
  final String policy;

  ConnectPhase _phase = ConnectPhase.idle;
  UserFacingError? _error;
  String? _sessionId;
  String? _pathKind;

  ConnectPhase get phase => _phase;
  UserFacingError? get error => _error;
  String? get sessionId => _sessionId;

  /// 服务端上报的连接路径（`p2p` / `relay`）；还没上报时为 null。
  String? get pathKind => _pathKind;

  /// 用户点「连接」。
  void start() {
    _phase = ConnectPhase.creating;
    _error = null;
    _sessionId = null;
    _pathKind = null;
    notifyListeners();
  }

  /// 服务端创建会话成功；`state` 是服务端返回的会话状态。
  void onCreated({required String sessionId, required String state}) {
    _sessionId = sessionId;
    switch (state) {
      case 'approved':
        _phase = ConnectPhase.approved;
      case 'active':
        _phase = ConnectPhase.active;
      case 'pending':
        _phase = policy == 'password'
            ? ConnectPhase.needsPassword
            : ConnectPhase.waitingApproval;
      default:
        _phase = ConnectPhase.waitingApproval;
    }
    notifyListeners();
  }

  /// 服务端上报了连接路径（`p2p` / `relay`）。
  ///
  /// 只更新字段、**不 notifyListeners**：轮询每 2 秒一次，路径几乎不会变，
  /// 为它重建整页没有意义；远控页在进入时读一次就够了。
  void onPathKind(String? pathKind) {
    _pathKind = pathKind;
  }

  /// 用户提交了连接码（本地先乐观推进，失败会走 [onError]）。
  ///
  /// **先改状态再通知**：反过来的话监听者拿到的还是旧 phase，
  /// 界面就一直停在「请输入连接码」——按钮点了像没反应。
  void onSubmitPassword() {
    if (_phase != ConnectPhase.needsPassword) return;
    _phase = ConnectPhase.creating;
    notifyListeners();
  }

  /// 服务端状态变更（WS 广播或轮询）。
  void onServerState(String state) {
    switch (state) {
      case 'approved':
        _phase = ConnectPhase.approved;
      case 'active':
        _phase = ConnectPhase.active;
      case 'pending':
        if (_phase != ConnectPhase.needsPassword) {
          _phase = ConnectPhase.waitingApproval;
        }
      case 'rejected':
      case 'expired':
        _phase = ConnectPhase.ended;
      case 'ended':
        _phase = ConnectPhase.ended;
      default:
        break;
    }
    notifyListeners();
  }

  /// 出错：可重试的错误停在 failed，不可重试的也停在 failed（但界面不给「重试」）。
  void onError(UserFacingError error) {
    _error = error;
    _phase = ConnectPhase.failed;
    notifyListeners();
  }

  /// 用户取消。
  void cancel() {
    if (_phase == ConnectPhase.ended) return;
    _phase = ConnectPhase.ended;
    notifyListeners();
  }

  bool get canRetry =>
      _phase == ConnectPhase.failed && (_error?.retryable ?? false);

  bool get isTerminal =>
      _phase == ConnectPhase.ended || _phase == ConnectPhase.failed;

  /// 界面标题。
  String get label {
    switch (_phase) {
      case ConnectPhase.idle:
        return '准备连接';
      case ConnectPhase.creating:
        return '正在建立会话…';
      case ConnectPhase.waitingApproval:
        return '等待对方同意';
      case ConnectPhase.needsPassword:
        return '请输入连接码';
      case ConnectPhase.approved:
        return '已放行，正在建立画面…';
      case ConnectPhase.active:
        return '已连接';
      case ConnectPhase.failed:
        return _error?.text ?? '连接失败';
      case ConnectPhase.ended:
        return '会话已结束';
    }
  }
}
