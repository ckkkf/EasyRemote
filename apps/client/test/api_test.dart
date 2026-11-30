import 'dart:convert';

import 'package:easyremote_client/api/er_api.dart';
import 'package:easyremote_client/api/errors.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';

void main() {
  group('错误文案（P8-T8）', () {
    test('已知 ER 码给出中文文案', () {
      final error = describeError('ER-1001');
      expect(error.text, '邮箱或密码不正确');
      expect(error.retryable, isFalse);
    });

    test('未知 ER 码不会暴露服务端原文', () {
      final error = describeError('ER-7777');
      expect(error.text, contains('ER-7777'));
      expect(error.text, contains('未知错误'));
    });

    test('网络类错误可重试，认证类不可重试', () {
      expect(describeError('ER-2002').retryable, isTrue);
      expect(describeError('ER-1003').retryable, isFalse);
    });

    test('离线错误与 ER 码区分开', () {
      expect(offlineError.code, 'ER-OFFLINE');
      expect(offlineError.retryable, isTrue);
    });
  });

  group('控制面客户端', () {
    test('登录成功后保存令牌并带上鉴权头', () async {
      final requests = <http.Request>[];
      final client = MockClient((request) async {
        requests.add(request);
        if (request.url.path == '/api/v1/auth/login') {
          return http.Response(
            jsonEncode({
              'access_token': 'at-1',
              'refresh_token': 'rt-1',
            }),
            200,
            headers: {'content-type': 'application/json'},
          );
        }
        return http.Response(
          jsonEncode({'items': <dynamic>[], 'has_more': false}),
          200,
          headers: {'content-type': 'application/json'},
        );
      });

      final api = ErApi(baseUrl: 'https://control.test', client: client);
      final pair =
          await api.login(identifier: 'a@b.c', password: 'password-123');
      expect(pair.accessToken, 'at-1');
      expect(api.accessToken, 'at-1');

      await api.listDevices();
      final listRequest = requests.last;
      expect(listRequest.headers['authorization'], 'Bearer at-1');
      expect(listRequest.url.queryParameters['limit'], '20');
    });

    test('错误体映射成 UserFacingError', () async {
      final client = MockClient((request) async {
        return http.Response(
          jsonEncode(
              {'code': 'ER-1001', 'message': 'invalid', 'request_id': 'req-9'}),
          401,
          headers: {'content-type': 'application/json'},
        );
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      await expectLater(
        api.login(identifier: 'a@b.c', password: 'x'),
        throwsA(isA<UserFacingError>()
            .having((e) => e.code, 'code', 'ER-1001')
            .having((e) => e.requestId, 'requestId', 'req-9')),
      );
    });

    test('连不上服务器抛离线错误而不是崩溃', () async {
      final client = MockClient((request) async {
        throw const SocketExceptionStub();
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      await expectLater(
        api.listDevices(),
        throwsA(
            isA<UserFacingError>().having((e) => e.code, 'code', 'ER-OFFLINE')),
      );
    });

    test('设备列表解析出状态文案', () async {
      final client = MockClient((request) async {
        return http.Response(
          jsonEncode({
            'items': [
              {
                'id': 'dev_1',
                'name': 'Mac Studio',
                'platform': 'macos',
                'online': true,
                'device_code': '123456789',
                'policy': 'unattended',
                'revoked': false,
              },
              {
                'id': 'dev_2',
                'name': 'Old PC',
                'platform': 'windows',
                'online': false,
                'device_code': '987654321',
                'policy': 'approval',
                'revoked': true,
              },
            ],
            'has_more': false,
          }),
          200,
          headers: {'content-type': 'application/json'},
        );
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      final page = await api.listDevices();
      expect(page.items.length, 2);
      expect(page.items.first.statusLabel, '在线 · 无人值守');
      expect(page.items.last.statusLabel, '已撤销');
      expect(page.hasMore, isFalse);
    });
  });
  group('连接 PIN（G14）', () {
    test('取到 PIN 时解析出码与剩余有效期', () async {
      final client = MockClient((request) async {
        expect(request.url.path, '/api/v1/devices/dev_abc/pin');
        return http.Response(
          jsonEncode({'pin': '482913', 'expires_in': 120}),
          200,
          headers: {'content-type': 'application/json'},
        );
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      final pin = await api.fetchDevicePin('dev_abc');
      expect(pin, isNotNull);
      expect(pin!.pin, '482913');
      expect(pin.expiresIn, 120);
    });

    test('没有 PIN 时返回 null 而不是抛错（免密路径）', () async {
      final client = MockClient((request) async {
        return http.Response(
          jsonEncode({
            'code': 'DEVICE_PIN_MISSING',
            'er_code': 'ER-2012',
            'message': 'this device has no active pairing pin',
          }),
          404,
          headers: {'content-type': 'application/json'},
        );
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      expect(await api.fetchDevicePin('dev_abc'), isNull);
    });

    test('其它错误照常抛出，不被当成「没有 PIN」', () async {
      final client = MockClient((request) async {
        return http.Response(
          jsonEncode({
            'code': 'DEVICE_NOT_FOUND',
            'message': 'device does not exist',
            'er_code': 'ER-2001',
          }),
          404,
          headers: {'content-type': 'application/json'},
        );
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      expect(
        () => api.fetchDevicePin('dev_abc'),
        throwsA(isA<UserFacingError>()),
      );
    });
  });

  group('可重试判定（两个方向都要对）', () {
    test('网络类错误可重试——这是用户最需要重试的一类', () {
      for (final code in [
        'ER-3001',
        'ER-3002',
        'ER-3003',
        'ER-3004',
        'ER-3005'
      ]) {
        expect(describeError(code).retryable, isTrue, reason: '$code 应当可重试');
      }
    });

    test('权限与状态冲突不可重试——重试一百次也是同样结果', () {
      for (final code in ['ER-4003', 'ER-4006', 'ER-1008']) {
        expect(describeError(code).retryable, isFalse, reason: '$code 不该可重试');
      }
    });

    test('设备离线可重试（对方可能刚上线）', () {
      expect(describeError('ER-2002').retryable, isTrue);
    });
  });

  group('令牌刷新（access token 只有 15 分钟）', () {
    test('过期后自动用 refresh token 换新令牌，并把请求重放一遍', () async {
      var loginCalls = 0;
      var refreshCalls = 0;
      var devicesCalls = 0;
      final client = MockClient((request) async {
        if (request.url.path == '/api/v1/auth/login') {
          loginCalls++;
          return http.Response(
            jsonEncode({'access_token': 'old', 'refresh_token': 'r1'}),
            200,
            headers: {'content-type': 'application/json'},
          );
        }
        if (request.url.path == '/api/v1/auth/refresh') {
          refreshCalls++;
          expect(request.body, contains('r1'));
          return http.Response(
            jsonEncode({'access_token': 'new', 'refresh_token': 'r2'}),
            200,
            headers: {'content-type': 'application/json'},
          );
        }
        devicesCalls++;
        final auth = request.headers['authorization'] ?? '';
        if (auth.contains('old')) {
          return http.Response(
            jsonEncode({'code': 'AUTH_TOKEN_EXPIRED', 'er_code': 'ER-1002'}),
            401,
            headers: {'content-type': 'application/json'},
          );
        }
        return http.Response(
          jsonEncode({'items': [], 'has_more': false}),
          200,
          headers: {'content-type': 'application/json'},
        );
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      await api.login(identifier: 'a@b.c', password: 'password-123');

      final page = await api.listDevices();

      expect(page.items, isEmpty);
      expect(loginCalls, 1);
      expect(refreshCalls, 1, reason: '必须真的刷一次');
      expect(devicesCalls, 2, reason: '第一次 401、刷新后重放一次');
    });

    test('刷新也失败时抛出原始错误，不无限重试', () async {
      var refreshCalls = 0;
      final client = MockClient((request) async {
        if (request.url.path == '/api/v1/auth/refresh') {
          refreshCalls++;
          return http.Response(
            jsonEncode({'code': 'AUTH_TOKEN_INVALID', 'er_code': 'ER-1003'}),
            401,
            headers: {'content-type': 'application/json'},
          );
        }
        return http.Response(
          jsonEncode({'code': 'AUTH_TOKEN_EXPIRED', 'er_code': 'ER-1002'}),
          401,
          headers: {'content-type': 'application/json'},
        );
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      await expectLater(api.listDevices(), throwsA(isA<UserFacingError>()));
      expect(refreshCalls, lessThanOrEqualTo(1), reason: '不能无限刷');
    });
  });

  group('离线设备要能看出「多久之前还在」', () {
    DeviceSummary device({required bool online, DateTime? lastSeen}) =>
        DeviceSummary(
          id: 'dev_1',
          name: '办公室 Mac',
          platform: 'macos',
          online: online,
          deviceCode: '123456789',
          policy: 'approval',
          revoked: false,
          lastSeen: lastSeen,
        );

    test('离线时给出「多久之前」', () {
      final justNow = device(
          online: false,
          lastSeen: DateTime.now().subtract(const Duration(seconds: 20)));
      expect(justNow.lastSeenLabel, '刚刚还在线');

      final minutes = device(
          online: false,
          lastSeen: DateTime.now().subtract(const Duration(minutes: 7)));
      expect(minutes.lastSeenLabel, '7 分钟前在线');

      final hours = device(
          online: false,
          lastSeen: DateTime.now().subtract(const Duration(hours: 5)));
      expect(hours.lastSeenLabel, '5 小时前在线');
    });

    test('在线时不显示——「3 秒前在线」没有意义', () {
      final online = device(
          online: true,
          lastSeen: DateTime.now().subtract(const Duration(minutes: 3)));
      expect(online.lastSeenLabel, isNull);
    });

    test('没有 last_seen 时不显示', () {
      expect(device(online: false).lastSeenLabel, isNull);
    });

    test('超过 30 天改用绝对日期，不写「365 天前」', () {
      final longAgo = device(
          online: false,
          lastSeen: DateTime.now().subtract(const Duration(days: 365)));
      final label = longAgo.lastSeenLabel!;
      expect(label, startsWith('最后在线 '));
      expect(label, contains('-'), reason: '应当是日期而不是「N 天前」');
      expect(label, isNot(contains('天前')));
    });
  });
  group('限流要给出具体秒数', () {
    test('detail 里的 retry_after 会变成文案里的秒数', () {
      final error = describeError('ER-1005', detail: 'retry_after=47');
      expect(error.retryAfter, const Duration(seconds: 47));
      expect(error.text, contains('47 秒'));
    });

    test('没有 detail 时退回原文案、不带秒数', () {
      final error = describeError('ER-1005');
      expect(error.retryAfter, isNull);
      expect(error.text, '操作太频繁，请稍后再试');
    });

    test('detail 里带别的键也能抠出 retry_after', () {
      // 服务端的 detail 是「key=value 用空格连起来」的约定，以后可能加键。
      final error = describeError('ER-1005',
          detail: 'attempts=5 retry_after=60 mode=fixed');
      expect(error.retryAfter, const Duration(seconds: 60));
    });

    test('retry_after 为 0 或非法时不当作等待时间', () {
      expect(
          describeError('ER-1005', detail: 'retry_after=0').retryAfter, isNull);
      expect(describeError('ER-1005', detail: 'retry_after=abc').retryAfter,
          isNull);
    });

    test('别的错误码即使带了 retry_after 也不改文案', () {
      final error = describeError('ER-1002', detail: 'retry_after=30');
      expect(error.retryAfter, const Duration(seconds: 30));
      expect(error.text, '登录已过期，请重新登录', reason: '只有限流才换成秒数文案');
    });
  });
}

/// 模拟连接失败（MockClient 里不能直接用 dart:io 的异常类型）。
class SocketExceptionStub implements Exception {
  const SocketExceptionStub();
}
