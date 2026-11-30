// 会话驱动：状态机与 API 的接缝。
//
// 这一层最容易出的问题是「错了但界面不动」：请求失败没推进状态、
// 或者把「设备不存在」当成「等批准」。所以每条路径都断言**状态**。

import 'dart:convert';

import 'package:easyremote_client/api/er_api.dart';
import 'package:easyremote_client/state/connect_machine.dart';
import 'package:easyremote_client/state/session.dart';
import 'package:easyremote_client/state/session_driver.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:http/http.dart' as http;
import 'package:http/testing.dart';

ErApi apiWith(MockClient client) =>
    ErApi(baseUrl: 'https://control.test', client: client);

http.Response jsonResponse(Object body, [int status = 200]) => http.Response(
      jsonEncode(body),
      status,
      headers: {'content-type': 'application/json'},
    );

void main() {
  group('SessionDriver', () {
    test('点连接 → 建会话 → 进入等批准', () async {
      final requests = <http.Request>[];
      final client = MockClient((request) async {
        requests.add(request);
        return jsonResponse({
          'id': 'sess_1',
          'state': 'pending',
          'host_device_id': 'dev_host',
          'controller_device_id': 'dev_ctrl',
          'controller_name': 'MacBook',
          'mode': 'control',
          'permissions': 7,
          'created_at': 1,
          'expires_at': 2,
        });
      });
      final machine = ConnectMachine(policy: 'approval');
      final driver = SessionDriver(api: apiWith(client), machine: machine);

      await driver.connect('dev_host');

      expect(requests.single.url.path, '/api/v1/sessions');
      final sent = jsonDecode(requests.single.body) as Map<String, dynamic>;
      expect(sent['target_device_id'], 'dev_host');
      expect(sent['mode'], 'control');
      expect(machine.phase, ConnectPhase.waitingApproval);
      expect(machine.sessionId, 'sess_1');
    });

    test('password 策略 → 提交连接码 → 进入已批准', () async {
      var calls = 0;
      final client = MockClient((request) async {
        calls++;
        if (request.url.path.endsWith('/verify')) {
          expect(
            (jsonDecode(request.body)
                as Map<String, dynamic>)['connect_password'],
            '123456',
          );
          return jsonResponse({'id': 'sess_2', 'state': 'approved'});
        }
        return jsonResponse({'id': 'sess_2', 'state': 'pending'});
      });
      final machine = ConnectMachine(policy: 'password');
      final driver = SessionDriver(api: apiWith(client), machine: machine);

      await driver.connect('dev_host');
      expect(machine.phase, ConnectPhase.needsPassword);

      await driver.submitPassword('123456');
      expect(calls, 2);
      expect(machine.phase, ConnectPhase.approved);
    });

    test('建会话失败 → 进入失败态并带上用户文案（不能静默）', () async {
      final client = MockClient((request) async {
        return jsonResponse({
          'code': 'DEVICE_OFFLINE',
          'er_code': 'ER-2002',
          'message': 'target device is offline',
        }, 409);
      });
      final machine = ConnectMachine(policy: 'approval');
      final driver = SessionDriver(api: apiWith(client), machine: machine);

      await driver.connect('dev_host');

      expect(machine.phase, ConnectPhase.failed);
      expect(machine.error?.code, 'ER-2002');
      expect(machine.error?.retryable, isTrue);
    });

    test('取消会结束会话，且结束失败不阻塞界面', () async {
      final client = MockClient((request) async {
        if (request.url.path.endsWith('/end')) {
          return jsonResponse({
            'code': 'SESSION_NOT_FOUND',
            'er_code': 'ER-3001',
            'message': 'session does not exist',
          }, 404);
        }
        return jsonResponse({'id': 'sess_3', 'state': 'pending'});
      });
      final machine = ConnectMachine(policy: 'approval');
      final driver = SessionDriver(api: apiWith(client), machine: machine);

      await driver.connect('dev_host');
      await driver.cancel();

      // 取消是终态（不是回到 idle）：界面据此显示「已结束」，而不是又弹一个「开始连接」。
      expect(machine.phase, ConnectPhase.ended);
      expect(machine.isTerminal, isTrue);
    });
  });

  group('失败与重试', () {
    test('可重试的失败之后，再点连接会真的再发一次请求', () async {
      var calls = 0;
      final client = MockClient((request) async {
        calls++;
        if (calls == 1) {
          // 第一次：网络类错误（可重试）。
          return http.Response(
            jsonEncode({
              'code': 'NET_STUN_TIMEOUT',
              'er_code': 'ER-3002',
              'message': '超时'
            }),
            504,
            headers: {'content-type': 'application/json'},
          );
        }
        return http.Response(
          jsonEncode({'id': 'sess_2', 'state': 'pending'}),
          200,
          headers: {'content-type': 'application/json'},
        );
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      final machine = ConnectMachine(policy: 'approval');
      final driver = SessionDriver(api: api, machine: machine);

      await driver.connect('dev_host');
      expect(machine.phase, ConnectPhase.failed);
      expect(machine.canRetry, isTrue);

      // 关键：失败态下再点「重试」必须真的发请求（以前这里直接 return，按钮是死的）。
      await driver.connect('dev_host');
      expect(calls, 2, reason: '重试必须真的再发一次建会话请求');
      expect(machine.phase, ConnectPhase.waitingApproval);
      expect(machine.error, isNull, reason: '重试成功要清掉上一次的错误');
    });

    test('不可重试的失败不提供重试（按钮也不该出现）', () async {
      final client = MockClient((request) async {
        return http.Response(
          jsonEncode({
            'code': 'AUTH_FORBIDDEN',
            'er_code': 'ER-1008',
            'message': '没有权限'
          }),
          403,
          headers: {'content-type': 'application/json'},
        );
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      final machine = ConnectMachine(policy: 'approval');
      final driver = SessionDriver(api: api, machine: machine);

      await driver.connect('dev_host');
      expect(machine.phase, ConnectPhase.failed);
      expect(machine.canRetry, isFalse);
    });
  });

  group('状态机通知顺序', () {
    test('提交连接码时，监听者看到的是 creating 而不是 needsPassword', () {
      final machine = ConnectMachine(policy: 'password');
      machine.onCreated(sessionId: 'sess_1', state: 'pending');
      expect(machine.phase, ConnectPhase.needsPassword);

      final seen = <ConnectPhase>[];
      machine.addListener(() => seen.add(machine.phase));
      machine.onSubmitPassword();

      // 以前是先 notifyListeners() 再改 phase，监听者拿到的还是 needsPassword，
      // 界面因此一直停在「请输入连接码」。
      expect(seen, [ConnectPhase.creating]);
    });

    test('不在 needsPassword 时提交连接码不产生任何通知', () {
      final machine = ConnectMachine(policy: 'approval');
      var notifications = 0;
      machine.addListener(() => notifications++);
      machine.onSubmitPassword();
      expect(notifications, 0);
    });
  });

  group('服务端历史', () {
    test('refreshHistory 会去服务端拉列表并解析状态文案', () async {
      final client = MockClient((request) async {
        expect(request.url.path, '/api/v1/sessions');
        return http.Response(
          jsonEncode({
            'items': [
              {
                'id': 'ses_1',
                'state': 'ended',
                'controller_name': '办公室 PC',
                'created_at': 1700000000000,
              },
              {
                'id': 'ses_2',
                'state': 'active',
                'controller_name': '笔记本',
                'created_at': 1700000100000,
              },
            ],
            'has_more': false,
          }),
          200,
          headers: {'content-type': 'application/json'},
        );
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      final session = SessionController(ErApiAdapter(api));

      await session.refreshHistory();

      expect(session.serverHistory.length, 2);
      expect(session.serverHistory.first.id, 'ses_1');
      expect(session.serverHistory.first.controllerName, '办公室 PC');
      expect(session.serverHistory.first.stateLabel, '已结束');
      expect(session.serverHistory.last.stateLabel, '进行中');
      expect(session.historyLoading, isFalse);
    });

    test('拉历史失败时把错误放进 error，不静默', () async {
      final client = MockClient((request) async {
        return http.Response(
          jsonEncode({
            'code': 'INTERNAL_ERROR',
            'er_code': 'ER-9001',
            'message': 'boom'
          }),
          500,
          headers: {'content-type': 'application/json'},
        );
      });
      final api = ErApi(baseUrl: 'https://control.test', client: client);
      final session = SessionController(ErApiAdapter(api));

      await session.refreshHistory();

      expect(session.error, isNotNull);
      expect(session.serverHistory, isEmpty);
    });
  });

  group('退出登录', () {
    test('退出会把上一个账号的数据全清掉（共用设备不能串号）', () async {
      final client = MockClient((request) async {
        if (request.url.path == '/api/v1/sessions') {
          return http.Response(
            jsonEncode({
              'items': [
                {
                  'id': 'ses_old',
                  'state': 'ended',
                  'controller_name': '办公室 PC',
                  'created_at': 1700000000000,
                },
              ],
              'has_more': false,
            }),
            200,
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
      final session = SessionController(ErApiAdapter(api));

      // 造一点「上一个账号」的数据。
      await session.refreshHistory();
      session.recordSession(
        deviceName: '办公室 PC',
        sessionId: 'ses_local',
        state: 'ended',
      );
      expect(session.serverHistory, isNotEmpty);
      expect(session.history, isNotEmpty);

      session.signOut();

      expect(session.signedIn, isFalse);
      expect(session.devices, isEmpty);
      expect(session.serverHistory, isEmpty, reason: '服务端历史必须清掉');
      expect(session.history, isEmpty, reason: '本机历史必须清掉');
      expect(session.error, isNull);
      expect(session.paused, isFalse);
    });
  });
}
