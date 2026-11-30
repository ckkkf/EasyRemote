// 客户端状态机（P8-T3）。
//
// 只做三件事：登录、拉设备、暴露状态。页面不直接碰 HTTP——所有网络调用走
// [ClientApi]，这样 widget 测试可以注入假实现，不碰网络。

import 'package:flutter/foundation.dart';

import '../api/er_api.dart';
import '../api/errors.dart';

/// 页面需要的控制面能力（[ErApi] 的实现子集，便于测试替身）。
abstract class ClientApi {
  Future<Captcha> fetchCaptcha();

  Future<TokenPair> login({
    required String identifier,
    required String password,
    String? captchaId,
    String? captchaCode,
  });

  Future<TokenPair> register({
    required String email,
    required String password,
    required String displayName,
    String? captchaId,
    String? captchaCode,
  });

  Future<PagedResult<DeviceSummary>> listDevices({int limit, String? cursor});

  /// 服务端会话历史（历史页的权威来源）。
  Future<PagedResult<SessionHistory>> listSessions({int limit, String? cursor});
}

/// [ErApi] 天然满足 [ClientApi]。
class ErApiAdapter implements ClientApi {
  ErApiAdapter(this._api);

  final ErApi _api;

  @override
  Future<Captcha> fetchCaptcha() => _api.fetchCaptcha();

  @override
  Future<TokenPair> login({
    required String identifier,
    required String password,
    String? captchaId,
    String? captchaCode,
  }) =>
      _api.login(
        identifier: identifier,
        password: password,
        captchaId: captchaId,
        captchaCode: captchaCode,
      );

  @override
  Future<TokenPair> register({
    required String email,
    required String password,
    required String displayName,
    String? captchaId,
    String? captchaCode,
  }) =>
      _api.register(
        email: email,
        password: password,
        displayName: displayName,
        captchaId: captchaId,
        captchaCode: captchaCode,
      );

  @override
  Future<PagedResult<DeviceSummary>> listDevices(
          {int limit = 20, String? cursor}) =>
      _api.listDevices(limit: limit, cursor: cursor);

  @override
  Future<PagedResult<SessionHistory>> listSessions(
          {int limit = 20, String? cursor}) =>
      _api.listSessions(limit: limit, cursor: cursor);
}

/// 会话与设备列表状态。
class SessionController extends ChangeNotifier {
  SessionController(this._api);

  final ClientApi _api;

  bool _signedIn = false;
  bool _loading = false;
  bool _paused = false;
  UserFacingError? _error;
  List<DeviceSummary> _devices = const [];

  final List<SessionHistoryEntry> _history = [];

  bool get signedIn => _signedIn;
  bool get loading => _loading;
  UserFacingError? get error => _error;
  List<DeviceSummary> get devices => _devices;

  /// 「暂停接受远控」：只影响本机的入站请求，不影响已建立的会话。
  bool get paused => _paused;

  void setPaused(bool value) {
    if (_paused == value) return;
    _paused = value;
    notifyListeners();
  }

  /// 本机连过的会话（新→旧）。内存态，重启即清空——**只作兜底**。
  List<SessionHistoryEntry> get history => List.unmodifiable(_history);

  /// 服务端拉回来的会话历史（权威来源，重启不丢）。
  List<SessionHistory> _serverHistory = const [];
  List<SessionHistory> get serverHistory => _serverHistory;
  bool _historyLoading = false;
  bool get historyLoading => _historyLoading;

  /// 从服务端拉历史。
  ///
  /// 为什么不让历史页只看内存：内存那份重启就没了，而用户真正想知道的是
  /// 「上周谁连过我这台机器」——那只有服务端有。
  Future<void> refreshHistory({int limit = 50}) async {
    _historyLoading = true;
    notifyListeners();
    try {
      final page = await _api.listSessions(limit: limit);
      _serverHistory = page.items;
      _error = null;
    } on UserFacingError catch (err) {
      _error = err;
    } finally {
      _historyLoading = false;
      notifyListeners();
    }
  }

  /// 记一条连接历史。由连接流程在会话结束时调用。
  void recordSession({
    required String deviceName,
    required String sessionId,
    required String state,
    DateTime? startedAt,
  }) {
    _history.insert(
      0,
      SessionHistoryEntry(
        deviceName: deviceName,
        sessionId: sessionId,
        state: state,
        startedAt: startedAt ?? DateTime.now(),
      ),
    );
    notifyListeners();
  }

  /// 注册；成功后直接进入已登录状态（服务端会同时下发令牌对）。
  ///
  /// 失败时和登录一样把 [UserFacingError] 放到 [error] 里——注册失败最常见的是
  /// 邮箱已占用（ER-1007）与验证码错（ER-1010），两种都要能显示给用户。
  Future<bool> signUp({
    required String email,
    required String password,
    required String displayName,
    String? captchaId,
    String? captchaCode,
  }) async {
    _loading = true;
    _error = null;
    notifyListeners();
    try {
      await _api.register(
        email: email,
        password: password,
        displayName: displayName,
        captchaId: captchaId,
        captchaCode: captchaCode,
      );
      _signedIn = true;
      await refreshDevices();
      return true;
    } on UserFacingError catch (err) {
      _error = err;
      return false;
    } finally {
      _loading = false;
      notifyListeners();
    }
  }

  /// 登录；失败时把 [UserFacingError] 放到 [error] 里。
  Future<bool> signIn({
    required String identifier,
    required String password,
    String? captchaId,
    String? captchaCode,
  }) async {
    _loading = true;
    _error = null;
    notifyListeners();
    try {
      await _api.login(
        identifier: identifier,
        password: password,
        captchaId: captchaId,
        captchaCode: captchaCode,
      );
      _signedIn = true;
      await refreshDevices();
      return true;
    } on UserFacingError catch (err) {
      _error = err;
      return false;
    } finally {
      _loading = false;
      notifyListeners();
    }
  }

  /// 拉设备列表（第一页）。
  Future<void> refreshDevices() async {
    _loading = true;
    _error = null;
    notifyListeners();
    try {
      final page = await _api.listDevices();
      _devices = page.items;
    } on UserFacingError catch (err) {
      _error = err;
    } finally {
      _loading = false;
      notifyListeners();
    }
  }

  /// 退出登录。
  ///
  /// **必须把上一个账号的数据全清掉**：这台机器可能是共用的，
  /// 下一个登录的人不该在历史页里看到「办公室 PC 上周连过这台机器」。
  /// 之前只清了 _devices，_history 与 _serverHistory 都留着。
  void signOut() {
    _signedIn = false;
    _devices = const [];
    _history.clear();
    _serverHistory = const [];
    _historyLoading = false;
    _error = null;
    _loading = false;
    _paused = false;
    notifyListeners();
  }
}

/// 一条连接历史（本机视角）。
class SessionHistoryEntry {
  const SessionHistoryEntry({
    required this.deviceName,
    required this.sessionId,
    required this.state,
    required this.startedAt,
  });

  final String deviceName;
  final String sessionId;

  /// 服务端会话状态（approved / active / ended / …）。
  final String state;
  final DateTime startedAt;

  /// 列表里怎么显示状态。
  String get stateLabel {
    switch (state) {
      case 'active':
        return '进行中';
      case 'approved':
        return '已批准';
      case 'pending':
        return '等待中';
      case 'ended':
        return '已结束';
      case 'rejected':
        return '被拒绝';
      case 'expired':
        return '已过期';
      default:
        return state;
    }
  }
}
