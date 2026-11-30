import 'package:easyremote_client/api/er_api.dart';
import 'package:easyremote_client/api/errors.dart';
import 'package:easyremote_client/pages/devices_page.dart';
import 'package:easyremote_client/pages/login_page.dart';
import 'package:easyremote_client/state/session.dart';
// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';

/// 假的控制面：不碰网络。
class FakeApi implements ClientApi {
  FakeApi({this.loginError, this.devices = const [], this.captcha});

  UserFacingError? loginError;
  List<DeviceSummary> devices;

  /// 设备列表被拉了几次（用于验「定时/下拉刷新真的发了请求」）。
  int listCalls = 0;
  Captcha? captcha;
  String? lastCaptchaCode;

  /// 最近一次注册用的邮箱（用例据此确认表单把值传下来了）。
  String? lastRegisterEmail;
  String? lastRegisterDisplayName;

  @override
  Future<Captcha> fetchCaptcha() async {
    final value = captcha;
    if (value == null) {
      throw describeError('ER-9001');
    }
    return value;
  }

  @override
  Future<TokenPair> login({
    required String identifier,
    required String password,
    String? captchaId,
    String? captchaCode,
  }) async {
    lastCaptchaCode = captchaCode;
    final error = loginError;
    if (error != null) {
      throw error;
    }
    return const TokenPair(accessToken: 'at', refreshToken: 'rt');
  }

  @override
  Future<TokenPair> register({
    required String email,
    required String password,
    required String displayName,
    String? captchaId,
    String? captchaCode,
  }) async {
    lastRegisterEmail = email;
    lastRegisterDisplayName = displayName;
    return const TokenPair(accessToken: 'at', refreshToken: 'rt');
  }

  @override
  Future<PagedResult<DeviceSummary>> listDevices(
      {int limit = 20, String? cursor}) async {
    listCalls++;
    return PagedResult(items: devices, hasMore: false);
  }

  /// 会话历史（历史页用）。默认空列表，用例按需覆盖。
  List<SessionHistory> sessions = const [];

  @override
  Future<PagedResult<SessionHistory>> listSessions(
          {int limit = 20, String? cursor}) async =>
      PagedResult(items: sessions, hasMore: false);
}

/// 1x1 透明 PNG。
const _pngBase64 =
    'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==';

DeviceSummary device({
  String id = 'dev_1',
  String name = 'Mac Studio',
  bool online = true,
  String policy = 'unattended',
  bool revoked = false,
}) =>
    DeviceSummary(
      id: id,
      name: name,
      platform: 'macos',
      online: online,
      deviceCode: '123456789',
      policy: policy,
      revoked: revoked,
    );

void main() {
  testWidgets('登录页展示验证码并在登录后进入设备列表', (tester) async {
    final api = FakeApi(
      captcha: const Captcha(id: 'cap-1', pngBase64: _pngBase64),
      devices: [device()],
    );
    final session = SessionController(api);

    await tester
        .pumpWidget(MaterialApp(home: LoginPage(session: session, api: api)));
    await tester.pumpAndSettle();

    expect(find.text('邮箱或用户名'), findsOneWidget);
    expect(find.text('图形验证码'), findsOneWidget);

    await tester.enterText(find.byType(TextField).first, 'a@b.c');
    await tester.enterText(find.byType(TextField).at(1), 'password-123');
    await tester.enterText(find.byType(TextField).at(2), '12345');
    await tester.tap(find.text('登录'));
    await tester.pumpAndSettle();

    expect(session.signedIn, isTrue);
    expect(api.lastCaptchaCode, '12345');
  });

  testWidgets('登录失败显示中文文案且不暴露服务端原文', (tester) async {
    final api = FakeApi(
      captcha: const Captcha(id: 'cap-1', pngBase64: _pngBase64),
      loginError: describeError('ER-1001'),
    );
    final session = SessionController(api);

    await tester
        .pumpWidget(MaterialApp(home: LoginPage(session: session, api: api)));
    await tester.pumpAndSettle();
    await tester.tap(find.text('登录'));
    await tester.pumpAndSettle();

    expect(find.byKey(const Key('login-error')), findsOneWidget);
    expect(find.text('邮箱或密码不正确'), findsOneWidget);
    expect(session.signedIn, isFalse);
  });

  testWidgets('设备列表展示状态与设备码', (tester) async {
    final api = FakeApi(devices: [
      device(),
      device(
          id: 'dev_2',
          name: 'Old PC',
          online: false,
          policy: 'approval',
          revoked: true),
    ]);
    final session = SessionController(api);
    await session.refreshDevices();

    await tester.pumpWidget(MaterialApp(home: DevicesPage(session: session)));
    await tester.pumpAndSettle();

    expect(find.text('Mac Studio'), findsOneWidget);
    expect(find.textContaining('在线 · 无人值守'), findsOneWidget);
    expect(find.textContaining('设备码 123456789'), findsNWidgets(2));
    expect(find.text('Old PC'), findsOneWidget);
    expect(find.textContaining('已撤销'), findsOneWidget);
  });

  testWidgets('没有设备时给出引导文案', (tester) async {
    final session = SessionController(FakeApi());
    await session.refreshDevices();
    await tester.pumpWidget(MaterialApp(home: DevicesPage(session: session)));
    await tester.pumpAndSettle();
    expect(find.textContaining('还没有设备'), findsOneWidget);
  });
}
