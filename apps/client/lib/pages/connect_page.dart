// 连接中页面（P8-T3）：三种方式共用。
//
// 页面只做展示与输入，状态推进全在 [ConnectMachine]。

// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import '../state/connect_machine.dart';

class ConnectPage extends StatefulWidget {
  const ConnectPage({
    super.key,
    required this.machine,
    this.onConnect,
    this.onSubmitPassword,
    this.onCancel,
  });

  final ConnectMachine machine;
  final void Function()? onConnect;
  final void Function(String password)? onSubmitPassword;
  final void Function()? onCancel;

  @override
  State<ConnectPage> createState() => _ConnectPageState();
}

class _ConnectPageState extends State<ConnectPage> {
  final _password = TextEditingController();

  @override
  Widget build(BuildContext context) {
    final machine = widget.machine;
    return Scaffold(
      appBar: AppBar(title: const Text('连接')),
      body: ListView(
        padding: const EdgeInsets.all(24),
        children: [
          Text(
            machine.label,
            key: const Key('connect-label'),
            style: Theme.of(context).textTheme.titleLarge,
          ),
          const SizedBox(height: 8),
          Text('方式：${_policyLabel(machine.policy)}'),
          const SizedBox(height: 24),
          if (machine.phase == ConnectPhase.idle)
            FilledButton(
              onPressed: widget.onConnect,
              child: const Text('开始连接'),
            ),
          if (machine.phase == ConnectPhase.needsPassword) ...[
            TextField(
              controller: _password,
              obscureText: true,
              decoration: const InputDecoration(
                labelText: '连接码',
                border: OutlineInputBorder(),
              ),
            ),
            const SizedBox(height: 12),
            FilledButton(
              onPressed: () => widget.onSubmitPassword?.call(_password.text),
              child: const Text('提交连接码'),
            ),
          ],
          if (machine.phase == ConnectPhase.creating ||
              machine.phase == ConnectPhase.waitingApproval ||
              machine.phase == ConnectPhase.approved)
            const Padding(
              padding: EdgeInsets.symmetric(vertical: 16),
              child: LinearProgressIndicator(),
            ),
          if (machine.phase == ConnectPhase.failed && machine.canRetry)
            FilledButton(
              onPressed: widget.onConnect,
              child: const Text('重试'),
            ),
          if (machine.phase != ConnectPhase.ended)
            TextButton(
              onPressed: widget.onCancel,
              child: const Text('取消'),
            ),
        ],
      ),
    );
  }

  static String _policyLabel(String policy) {
    switch (policy) {
      case 'password':
        return '需要连接码';
      case 'unattended':
        return '无人值守（直接放行）';
      default:
        return '需要对方同意';
    }
  }
}
