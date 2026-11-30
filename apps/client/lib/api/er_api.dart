// 控制面 HTTP 客户端（P8-T1/T3）。
//
// 只做三件事：拼请求、解错误、给出强类型结果。不缓存、不重试（重试由上层状态机决定）。

import 'dart:convert';
import 'dart:io';
import 'dart:math';

import 'package:http/http.dart' as http;

import 'errors.dart';

/// 控制面客户端。
class ErApi {
  ErApi({required this.baseUrl, http.Client? client})
      : _client = client ?? http.Client();

  /// 例如 `https://api.example.com`。
  final String baseUrl;
  final http.Client _client;

  String? _accessToken;
  String? _refreshToken;

  /// 本机作为「主控端设备」的设备令牌。
  ///
  /// 为什么需要：`POST /sessions` 要求**设备作用域**的令牌（R4.3：会话发起方
  /// 必须是一台设备）。只拿用户令牌去建会话，服务端一律 403 —— 界面上就是
  /// 「账号不可用（已封禁或无权访问）」，连申请都发不出去。
  String? _deviceToken;

  /// 正在刷新时别的请求不要重复刷（否则会打一串 refresh）。
  bool _refreshing = false;

  /// 登录后保存的访问令牌。
  String? get accessToken => _accessToken;

  /// 图形验证码（P2-T3）：返回 id 与 PNG base64。
  Future<Captcha> fetchCaptcha() async {
    final body = await _send('POST', '/api/v1/auth/captcha');
    return Captcha.fromJson(body as Map<String, dynamic>);
  }

  /// 注册（P2-T1/T4）。
  Future<TokenPair> register({
    required String email,
    required String password,
    required String displayName,
    String? username,
    String? captchaId,
    String? captchaCode,
  }) async {
    final body = await _send('POST', '/api/v1/auth/register', body: {
      'email': email,
      'password': password,
      'display_name': displayName,
      if (username != null) 'username': username,
      if (captchaId != null) 'captcha_id': captchaId,
      if (captchaCode != null) 'captcha_code': captchaCode,
    });
    final pair = TokenPair.fromJson(body as Map<String, dynamic>);
    _accessToken = pair.accessToken;
    _refreshToken = pair.refreshToken;
    // 登录后立刻把自己注册成设备：不这么做的话，点「连接」会 403
    // （「账号不可用（已封禁或无权访问）」）。
    await _ensureControllerDevice();
    return pair;
  }

  /// 登录（邮箱或用户名）。
  Future<TokenPair> login({
    required String identifier,
    required String password,
    String? captchaId,
    String? captchaCode,
  }) async {
    final body = await _send('POST', '/api/v1/auth/login', body: {
      'identifier': identifier,
      'password': password,
      if (captchaId != null) 'captcha_id': captchaId,
      if (captchaCode != null) 'captcha_code': captchaCode,
      'device_hint': 'flutter-client',
    });
    final pair = TokenPair.fromJson(body as Map<String, dynamic>);
    _accessToken = pair.accessToken;
    _refreshToken = pair.refreshToken;
    return pair;
  }

  /// 把自己注册成一台「主控端设备」，之后所有请求都用设备令牌。
  ///
  /// 幂等：令牌落在 `~/.easyremote/client-device.json`，重启复用；
  /// 令牌失效（设备被撤销/账号换库）时才重新注册。
  Future<void> _ensureControllerDevice() async {
    final stored = await _readStoredDevice();
    if (stored != null) {
      _deviceToken = stored;
      // 探一下这个令牌还认不认：`/devices` 用设备令牌也能读（服务端解析出账号）。
      try {
        await _send('GET', '/api/v1/devices?limit=1');
        return;
      } on UserFacingError {
        // 令牌废了，走下面的重新注册。
        _deviceToken = null;
      }
    }

    // 公钥：32 字节随机数，base64url 无填充（服务端按 base64url 解析）。
    final random = Random.secure();
    final seed = List<int>.generate(32, (_) => random.nextInt(256));
    final publicKey = base64Url.encode(seed).replaceAll('=', '');
    final platform = Platform.isWindows
        ? 'windows'
        : Platform.isMacOS
            ? 'macos'
            : 'linux';
    final body = await _send('POST', '/api/v1/devices', body: {
      'name': '本机客户端',
      'public_key': publicKey,
      'os_version': Platform.operatingSystemVersion,
      'capabilities': {
        'platform': platform,
        'os_version': Platform.operatingSystemVersion,
        'arch': 'unknown',
        'app_version': '0.1.0',
        // 主控端：只拉流不采集。
        'can_host': false,
        'can_control': true,
        'capture_backends': <String>[],
        'encoders': <Object>[],
        'decoders': <String>[],
        'audio_capture': false,
        'audio_playback': true,
        'clipboard_text': true,
        'clipboard_image': false,
        'file_transfer': true,
        'gamepad': false,
        'multiple_displays': false,
        'hardware_cursor': false,
      },
    });
    final map = body as Map<String, dynamic>;
    _deviceToken = map['device_token'] as String?;
    if (_deviceToken != null) await _storeDevice(_deviceToken!);
  }

  /// 设备令牌的落盘位置（桌面端；web 目标用不了 dart:io，本客户端只构建桌面）。
  File get _deviceFile {
    final home = Platform.environment['HOME'] ??
        Platform.environment['USERPROFILE'] ??
        '.';
    return File('$home/.easyremote/client-device.json');
  }

  Future<String?> _readStoredDevice() async {
    try {
      final file = _deviceFile;
      if (!await file.exists()) return null;
      final map = jsonDecode(await file.readAsString()) as Map<String, dynamic>;
      return map['device_token'] as String?;
    } catch (_) {
      return null;
    }
  }

  Future<void> _storeDevice(String token) async {
    try {
      final file = _deviceFile;
      await file.parent.create(recursive: true);
      await file.writeAsString(jsonEncode({'device_token': token}));
    } catch (_) {
      // 存不下不影响这次运行：本次会话里 _deviceToken 已经在内存里了。
    }
  }

  /// 设备列表（游标分页）。
  /// 列出本账号的会话（游标分页）。
  ///
  /// 历史页靠它拿**服务端**的记录：本地内存那份重启就没了，
  /// 而服务端每条会话都有 `created_at` 与终态，才是真正的历史。
  Future<PagedResult<SessionHistory>> listSessions({
    int limit = 20,
    String? cursor,
  }) async {
    final query = <String>[
      'limit=$limit',
      if (cursor != null && cursor.isNotEmpty) 'cursor=$cursor',
    ].join('&');
    final body = await _send('GET', '/api/v1/sessions?$query');
    return PagedResult<SessionHistory>.fromJson(
      body as Map<String, dynamic>,
      (json) => SessionHistory.fromJson(json),
    );
  }

  Future<PagedResult<DeviceSummary>> listDevices(
      {int limit = 20, String? cursor}) async {
    final query = StringBuffer('?limit=$limit');
    if (cursor != null) query.write('&cursor=$cursor');
    final body = await _send('GET', '/api/v1/devices$query');
    return PagedResult.fromJson(
      body as Map<String, dynamic>,
      (json) => DeviceSummary.fromJson(json),
    );
  }

  /// 取用被控端的一次性连接 PIN（G14：用户不用手输）。
  ///
  /// 返回 null 表示该设备当前没有 PIN（免密策略，或已被取用/过期）——
  /// 服务端用 ER-2012 `DEVICE_PIN_MISSING` 表达这种情况，这里翻成 null，
  /// 让调用方按「免密」处理，而不是弹一个错误给用户。
  ///
  /// **现状（2026-11-30）**：这个方法只有测试在调，**没有生产调用方**。
  /// PIN 是「主控端与被控端的 Sunshine 配对」要用的，而那一步属于主链第 7 步
  /// （取建连参数 / 数据通道），Flutter 侧还没走到（G35）。
  /// 在接上之前，**不要以为 PIN 已经能自动取了**。
  Future<DevicePin?> fetchDevicePin(String deviceId) async {
    try {
      final body = await _send('GET', '/api/v1/devices/$deviceId/pin');
      return DevicePin.fromJson(body as Map<String, dynamic>);
    } on UserFacingError catch (error) {
      if (error.code == 'ER-2012') return null;
      rethrow;
    }
  }

  /// 客户端启动聚合下发（P4-T6）。
  ///
  /// **现状（2026-11-30）：这个方法没有调用方。** 它一次给出：版本门禁、
  /// TLS pin、运行期开关、EasyTier 入网参数、串流模板、权益位、以及
  /// `require_signature`（服务端是否强制请求签名）。
  ///
  /// 为什么还留着：这是客户端启动时**唯一**该读的配置入口，接上去只要在
  /// 启动流程里调一次并把结果传进各个 store。没接的原因不是忘了，是
  /// 「接了也没有消费者」——版本门禁服务端会拦（返回 ER-1012），
  /// 入网参数要等数据通道（G35），运行期开关还没有对应界面。
  ///
  /// 真正值得先接的一条：`require_signature=true` 时本客户端**根本不签名**
  /// （见 G30），现在只会表现为「所有请求莫名 401」。接上后应当直接告诉用户
  /// 「服务端要求请求签名，本客户端不支持，请联系管理员」。
  Future<ClientBootstrap> clientBootstrap() async {
    final body = await _send('GET', '/api/v1/client/bootstrap');
    return ClientBootstrap.fromJson(body as Map<String, dynamic>);
  }

  /// 建会话（P8-T3）：返回会话 id 与状态，交给 `ConnectMachine.onCreated`。
  Future<SessionSummary> createSession({
    required String deviceId,
    String mode = 'control',
    String? reason,
  }) async {
    final body = await _send('POST', '/api/v1/sessions', body: {
      'target_device_id': deviceId,
      'mode': mode,
      if (reason != null) 'reason': reason,
    });
    return SessionSummary.fromJson(body as Map<String, dynamic>);
  }

  /// 提交连接码（被控端开了 password 策略时）。
  Future<SessionSummary> verifySessionCode(
      String sessionId, String code) async {
    final body =
        await _send('POST', '/api/v1/sessions/$sessionId/verify', body: {
      'connect_password': code,
    });
    return SessionSummary.fromJson(body as Map<String, dynamic>);
  }

  /// 结束会话；服务端幂等，重复调用不报错。
  Future<SessionSummary> endSession(String sessionId) async {
    final body = await _send('POST', '/api/v1/sessions/$sessionId/end', body: {
      'reason': 'controller ended the session',
    });
    return SessionSummary.fromJson(body as Map<String, dynamic>);
  }

  /// 查一次会话状态（等批准时轮询用）。
  Future<SessionSummary> getSession(String sessionId) async {
    final body = await _send('GET', '/api/v1/sessions/$sessionId');
    return SessionSummary.fromJson(body as Map<String, dynamic>);
  }

  /// 用 refresh token 换一对新的令牌。
  ///
  /// access token 只有 15 分钟（服务端 `access_token_ttl` 默认 900 秒），
  /// 不做刷新的话，用满 15 分钟后**每个请求都会 401**，用户被迫重新登录——
  /// 而他手里明明有一个 30 天有效的 refresh token。
  Future<bool> _refreshAccessToken() async {
    final refresh = _refreshToken;
    if (refresh == null || refresh.isEmpty) return false;
    if (_refreshing) return false;
    _refreshing = true;
    try {
      final body = await _send(
        'POST',
        '/api/v1/auth/refresh',
        body: {'refresh_token': refresh},
        allowRefresh: false, // 刷新自己失败就不要再递归刷新
      );
      final pair = TokenPair.fromJson(body as Map<String, dynamic>);
      _accessToken = pair.accessToken;
      _refreshToken = pair.refreshToken;
      return true;
    } on UserFacingError {
      // 刷新也失败：把令牌清掉，让上层走「请重新登录」。
      _accessToken = null;
      _refreshToken = null;
      return false;
    } finally {
      _refreshing = false;
    }
  }

  Future<Object?> _send(
    String method,
    String path, {
    Object? body,
    bool allowRefresh = true,
  }) async {
    final uri = Uri.parse('$baseUrl$path');
    final headers = <String, String>{
      'content-type': 'application/json',
      // 有设备令牌就用它：设备作用域的接口（建会话等）只认这个。
      if (_deviceToken != null)
        'authorization': 'Bearer $_deviceToken'
      else if (_accessToken != null)
        'authorization': 'Bearer $_accessToken',
    };
    http.Response response;
    try {
      final request = http.Request(method, uri)..headers.addAll(headers);
      if (body != null) request.body = jsonEncode(body);
      final streamed = await _client.send(request);
      response = await http.Response.fromStream(streamed);
    } catch (_) {
      // 连不上 = 离线，不是服务端错误。
      throw offlineError;
    }

    final decoded = response.body.isEmpty
        ? null
        : jsonDecode(utf8.decode(response.bodyBytes));
    if (response.statusCode >= 200 && response.statusCode < 300) {
      return decoded;
    }
    // 错误体是扁平的 {code,message,detail?,request_id}（服务端契约）。
    final map =
        decoded is Map<String, dynamic> ? decoded : const <String, dynamic>{};
    // 服务端同时给「机器名」(code) 与「ER 编号」(er_code)：优先用编号，
    // 这样客户端只维护一张 ER 码表；老服务端没有 er_code 时退回 code。
    final erCode = map['er_code'] as String?;
    final code =
        erCode ?? (map['code'] as String?) ?? 'ER-${response.statusCode}';

    // 令牌过期（ER-1002/1003）→ 用 refresh token 换一对新的，**把这次请求重放一遍**。
    // 只重放一次：刷新后仍 401 说明 refresh token 也废了，交给上层要求重新登录。
    final expired = code == 'ER-1002' || code == 'ER-1003';
    if (allowRefresh && expired && await _refreshAccessToken()) {
      return _send(method, path, body: body, allowRefresh: false);
    }
    throw describeError(
      code,
      requestId: map['request_id'] as String?,
      detail: map['detail'] as String?,
    );
  }

  void close() => _client.close();
}

/// 客户端启动配置（`GET /client/bootstrap` 的子集）。
///
/// 只解析客户端**真的会用**的字段；其余（入网参数、串流模板、权益位）
/// 等各自的消费者出现时再加——先摆一堆没人读的字段只会变成噪音。
class ClientBootstrap {
  const ClientBootstrap({
    required this.requireSignature,
    required this.minClientVersion,
  });

  factory ClientBootstrap.fromJson(Map<String, dynamic> json) {
    return ClientBootstrap(
      requireSignature: (json['require_signature'] as bool?) ?? false,
      minClientVersion: (json['min_client_version'] as String?) ?? '',
    );
  }

  /// 服务端是否强制请求签名。
  ///
  /// 本客户端**不签名**（见 G30）。为 true 时所有受保护请求都会被拒，
  /// 所以要在界面上直说，而不是让用户看到一串「登录已过期」。
  final bool requireSignature;

  /// 服务端要求的最低客户端版本。
  final String minClientVersion;
}

/// 令牌对。
class TokenPair {
  const TokenPair({required this.accessToken, required this.refreshToken});

  final String accessToken;
  final String refreshToken;

  factory TokenPair.fromJson(Map<String, dynamic> json) => TokenPair(
        accessToken: json['access_token'] as String,
        refreshToken: json['refresh_token'] as String,
      );
}

/// 图形验证码。
class Captcha {
  const Captcha({required this.id, required this.pngBase64});

  final String id;
  final String pngBase64;

  factory Captcha.fromJson(Map<String, dynamic> json) => Captcha(
        id: json['captcha_id'] as String,
        pngBase64: json['png_base64'] as String,
      );
}

/// 游标分页容器（不叫 Page：Flutter 也导出同名 widget）。
/// 服务端会话记录（历史页用）。
class SessionHistory {
  const SessionHistory({
    required this.id,
    required this.state,
    required this.controllerName,
    required this.createdAt,
    this.pathKind,
  });

  factory SessionHistory.fromJson(Map<String, dynamic> json) {
    return SessionHistory(
      id: json['id'] as String,
      state: json['state'] as String,
      controllerName: (json['controller_name'] as String?) ?? '',
      createdAt: DateTime.fromMillisecondsSinceEpoch(
        (json['created_at'] as num?)?.toInt() ?? 0,
      ),
      pathKind: json['path_kind'] as String?,
    );
  }

  final String id;

  /// 服务端状态：pending / approved / active / ended / rejected / expired。
  final String state;
  final String controllerName;
  final DateTime createdAt;

  /// 连接路径：`p2p` / `relay`，激活前为 null。
  final String? pathKind;

  /// 历史页怎么显示状态。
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

class PagedResult<T> {
  const PagedResult(
      {required this.items, required this.hasMore, this.nextCursor});

  final List<T> items;
  final bool hasMore;
  final String? nextCursor;

  factory PagedResult.fromJson(
    Map<String, dynamic> json,
    T Function(Map<String, dynamic>) item,
  ) {
    final raw = (json['items'] as List<dynamic>? ?? const []);
    return PagedResult(
      items: raw.map((entry) => item(entry as Map<String, dynamic>)).toList(),
      hasMore: json['has_more'] as bool? ?? false,
      nextCursor: json['next_cursor'] as String?,
    );
  }
}

/// 设备摘要（列表页只需要这些字段）。
/// 会话摘要（只取客户端要用的字段）。
class SessionSummary {
  SessionSummary({
    required this.id,
    required this.state,
    this.ticket,
    this.pathKind,
  });

  factory SessionSummary.fromJson(Map<String, dynamic> json) => SessionSummary(
        id: json['id'] as String,
        state: json['state'] as String,
        ticket: json['ticket'] as String?,
        pathKind: json['path_kind'] as String?,
      );

  final String id;
  final String state;
  final String? ticket;

  /// 连接路径：`p2p` / `relay`，还没上报时为 null。
  final String? pathKind;
}

/// 一次性连接 PIN。
class DevicePin {
  DevicePin({required this.pin, required this.expiresIn});

  factory DevicePin.fromJson(Map<String, dynamic> json) => DevicePin(
        pin: json['pin'] as String,
        expiresIn: (json['expires_in'] as num).toInt(),
      );

  final String pin;
  final int expiresIn;
}

class DeviceSummary {
  const DeviceSummary({
    required this.id,
    required this.name,
    required this.platform,
    required this.online,
    required this.deviceCode,
    required this.policy,
    required this.revoked,
    this.lastSeen,
  });

  final String id;
  final String name;
  final String platform;
  final bool online;
  final String deviceCode;
  final String policy;
  final bool revoked;

  /// 最后一次在线时间（服务端 `last_seen`）；没上报时为 null。
  ///
  /// 只在**离线**时显示——在线的设备说「最后在线 3 秒前」没有意义。
  final DateTime? lastSeen;

  factory DeviceSummary.fromJson(Map<String, dynamic> json) => DeviceSummary(
        id: json['id'] as String,
        name: json['name'] as String,
        platform: json['platform'] as String,
        online: json['online'] as bool? ?? false,
        deviceCode: json['device_code'] as String? ?? '',
        policy: json['policy'] as String? ?? 'approval',
        revoked: json['revoked'] as bool? ?? false,
        lastSeen: (json['last_seen'] as num?) == null
            ? null
            : DateTime.fromMillisecondsSinceEpoch(
                (json['last_seen'] as num).toInt(),
              ),
      );

  /// 离线时显示的「最后在线多久之前」；在线或没数据时为 null。
  ///
  /// 只给「离线」用：一台机器突然不在了，用户第一个问题就是「多久之前还在」。
  ///
  /// 分档与 Web 控制台的 `formatRelative` 对齐，只差两处：
  /// ① 不到 1 分钟统一说「刚刚」（列表里不显示秒）；
  /// ② **超过 30 天改用绝对日期**——「365 天前在线」不如直接写「2025-11-30 10:00」。
  String? get lastSeenLabel {
    final seen = lastSeen;
    if (seen == null || online) return null;
    final gap = DateTime.now().difference(seen);
    if (gap.isNegative || gap.inMinutes < 1) return '刚刚还在线';
    if (gap.inMinutes < 60) return '${gap.inMinutes} 分钟前在线';
    if (gap.inHours < 24) return '${gap.inHours} 小时前在线';
    if (gap.inDays < 30) return '${gap.inDays} 天前在线';
    String two(int value) => value.toString().padLeft(2, '0');
    return '最后在线 ${seen.year}-${two(seen.month)}-${two(seen.day)} '
        '${two(seen.hour)}:${two(seen.minute)}';
  }

  /// 列表里怎么显示状态。
  String get statusLabel {
    if (revoked) return '已撤销';
    if (!online) return '离线';
    switch (policy) {
      case 'unattended':
        return '在线 · 无人值守';
      case 'password':
        return '在线 · 需要连接码';
      default:
        return '在线 · 需批准';
    }
  }
}
