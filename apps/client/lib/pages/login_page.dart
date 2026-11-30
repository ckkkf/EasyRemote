// 登录页（P8-T3）：邮箱或用户名 + 密码 + 图形验证码。
//
// 约定：错误只用 [UserFacingError] 的中文文案展示；不显示堆栈，不显示服务端原文。

import 'dart:convert';
import 'dart:typed_data';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import '../api/er_api.dart';
import '../api/errors.dart';
import '../state/session.dart';

class LoginPage extends StatefulWidget {
  const LoginPage({super.key, required this.session, required this.api});

  final SessionController session;
  final ClientApi api;

  @override
  State<LoginPage> createState() => _LoginPageState();
}

class _LoginPageState extends State<LoginPage> {
  final _identifier = TextEditingController();
  final _password = TextEditingController();
  final _captchaCode = TextEditingController();
  final _displayName = TextEditingController();

  /// 当前是「登录」还是「注册」表单。注册是新装客户端的第一步（§11 第 1 条）。
  bool _registering = false;
  Captcha? _captcha;
  String? _captchaProblem;

  @override
  void initState() {
    super.initState();
    _refreshCaptcha();
  }

  Future<void> _refreshCaptcha() async {
    try {
      final captcha = await widget.api.fetchCaptcha();
      if (!mounted) return;
      setState(() {
        _captcha = captcha;
        _captchaCode.clear();
        _captchaProblem = null;
      });
    } on UserFacingError catch (err) {
      if (!mounted) return;
      // 服务端没开验证码时降级为「无验证码表单」，但把原因留在界面上。
      setState(() {
        _captcha = null;
        _captchaProblem = err.text;
      });
    }
  }

  Future<void> _submit() async {
    final captchaId = _captcha?.id;
    final captchaCode = _captcha == null ? null : _captchaCode.text.trim();
    final ok = _registering
        ? await widget.session.signUp(
            email: _identifier.text.trim(),
            password: _password.text,
            displayName: _displayName.text.trim(),
            captchaId: captchaId,
            captchaCode: captchaCode,
          )
        : await widget.session.signIn(
            identifier: _identifier.text.trim(),
            password: _password.text,
            captchaId: captchaId,
            captchaCode: captchaCode,
          );
    if (!ok && mounted) {
      // 验证码一次性：失败后必须换一张。
      await _refreshCaptcha();
    }
  }

  void _toggleMode() {
    setState(() {
      _registering = !_registering;
      _displayName.clear();
    });
    // 切模式也换一张验证码：旧的那张可能已经被上一次提交消费掉了。
    _refreshCaptcha();
  }

  @override
  Widget build(BuildContext context) {
    return AnimatedBuilder(
      animation: widget.session,
      builder: (context, _) {
        final error = widget.session.error;
        return Scaffold(
          appBar: AppBar(
            title: Text(_registering ? '注册 EasyRemote' : '登录 EasyRemote'),
          ),
          body: ListView(
            padding: const EdgeInsets.all(24),
            children: [
              TextField(
                controller: _identifier,
                decoration: InputDecoration(
                  labelText: _registering ? '邮箱' : '邮箱或用户名',
                  border: const OutlineInputBorder(),
                ),
                autocorrect: false,
              ),
              if (_registering) ...[
                const SizedBox(height: 16),
                TextField(
                  key: const Key('display-name'),
                  controller: _displayName,
                  decoration: const InputDecoration(
                    labelText: '显示名称（别人在设备列表里看到的名字）',
                    border: OutlineInputBorder(),
                  ),
                ),
              ],
              const SizedBox(height: 16),
              TextField(
                controller: _password,
                obscureText: true,
                decoration: const InputDecoration(
                  labelText: '密码',
                  border: OutlineInputBorder(),
                ),
              ),
              if (_captcha != null) ...[
                const SizedBox(height: 16),
                Row(
                  crossAxisAlignment: CrossAxisAlignment.end,
                  children: [
                    Expanded(
                      child: TextField(
                        controller: _captchaCode,
                        keyboardType: TextInputType.number,
                        decoration: const InputDecoration(
                          labelText: '图形验证码',
                          border: OutlineInputBorder(),
                        ),
                      ),
                    ),
                    const SizedBox(width: 12),
                    GestureDetector(
                      onTap: _refreshCaptcha,
                      child: Image.memory(
                        _captchaPng(_captcha!),
                        width: 150,
                        height: 50,
                        gaplessPlayback: true,
                      ),
                    ),
                  ],
                ),
              ],
              if (_captchaProblem != null) ...[
                const SizedBox(height: 12),
                Text(
                  '验证码不可用：$_captchaProblem',
                  style: TextStyle(color: Theme.of(context).colorScheme.error),
                ),
              ],
              const SizedBox(height: 24),
              FilledButton(
                key: const Key('submit'),
                onPressed: widget.session.loading ? null : _submit,
                child: widget.session.loading
                    ? const SizedBox(
                        width: 18,
                        height: 18,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      )
                    : Text(_registering ? '注册并登录' : '登录'),
              ),
              TextButton(
                key: const Key('toggle-mode'),
                onPressed: widget.session.loading ? null : _toggleMode,
                child: Text(_registering ? '已有账号？去登录' : '还没有账号？去注册'),
              ),
              if (error != null) ...[
                const SizedBox(height: 16),
                Text(
                  error.text,
                  key: const Key('login-error'),
                  style: TextStyle(color: Theme.of(context).colorScheme.error),
                ),
              ],
            ],
          ),
        );
      },
    );
  }
}

Uint8List _captchaPng(Captcha captcha) =>
    base64Decode(captcha.pngBase64.replaceAll(RegExp(r'\s'), ''));
