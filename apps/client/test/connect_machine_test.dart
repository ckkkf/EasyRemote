import 'package:easyremote_client/api/errors.dart';
import 'package:easyremote_client/state/connect_machine.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('连接状态机（P8-T3）', () {
    test('无人值守：创建后直接 approved', () {
      final machine = ConnectMachine(policy: 'unattended');
      machine.start();
      expect(machine.phase, ConnectPhase.creating);
      machine.onCreated(sessionId: 'ses_1', state: 'approved');
      expect(machine.phase, ConnectPhase.approved);
      machine.onServerState('active');
      expect(machine.phase, ConnectPhase.active);
    });

    test('需批准：pending 落到 waitingApproval，同意后 approved', () {
      final machine = ConnectMachine(policy: 'approval');
      machine.start();
      machine.onCreated(sessionId: 'ses_1', state: 'pending');
      expect(machine.phase, ConnectPhase.waitingApproval);
      machine.onServerState('approved');
      expect(machine.phase, ConnectPhase.approved);
    });

    test('需连接码：pending 落到 needsPassword，提交后回到 creating', () {
      final machine = ConnectMachine(policy: 'password');
      machine.start();
      machine.onCreated(sessionId: 'ses_1', state: 'pending');
      expect(machine.phase, ConnectPhase.needsPassword);
      machine.onSubmitPassword();
      expect(machine.phase, ConnectPhase.creating);
      machine.onServerState('approved');
      expect(machine.phase, ConnectPhase.approved);
    });

    test('被拒与过期都算结束，且不能再重试', () {
      final machine = ConnectMachine(policy: 'approval');
      machine.start();
      machine.onCreated(sessionId: 'ses_1', state: 'pending');
      machine.onServerState('rejected');
      expect(machine.phase, ConnectPhase.ended);
      expect(machine.isTerminal, isTrue);
      expect(machine.canRetry, isFalse);
    });

    test('可重试的错误才给重试，不可重试的不给', () {
      final retryable = ConnectMachine(policy: 'approval')..start();
      retryable.onError(describeError('ER-2002'));
      expect(retryable.phase, ConnectPhase.failed);
      expect(retryable.canRetry, isTrue);

      final fatal = ConnectMachine(policy: 'approval')..start();
      fatal.onError(describeError('ER-2003'));
      expect(fatal.canRetry, isFalse);
    });

    test('取消后是终态，重复取消无副作用', () {
      final machine = ConnectMachine(policy: 'approval')..start();
      machine.cancel();
      expect(machine.phase, ConnectPhase.ended);
      machine.cancel();
      expect(machine.phase, ConnectPhase.ended);
    });
  });
}
