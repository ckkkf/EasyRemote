// 错误码 → 用户可见文案（P8-T8）。
//
// 客户端**只**按 ER 码渲染中文文案：不显示堆栈、不显示服务端 message 原文。
// 未知码统一落到「未知错误」并提示带 request_id 联系支持，避免把内部信息漏出去。

/// 一条用户可见的错误。
class UserFacingError implements Exception {
  const UserFacingError(this.code, this.text,
      {this.requestId, this.retryable = false, this.retryAfter});

  /// ER 码，例如 `ER-1001`。
  final String code;
  final String text;
  final String? requestId;

  /// 是否值得让用户「重试」：网络类错误为 true。
  final bool retryable;

  /// 服务端建议等多久再试（来自限流响应 detail 里的 `retry_after=秒`）。
  ///
  /// 只有限流类错误会带。UI 应当把「稍后再试」换成具体秒数，
  /// 并且**不要**在这段时间内自动重试——那正是限流想阻止的行为。
  final Duration? retryAfter;

  @override
  String toString() => 'UserFacingError($code, $text)';
}

const Map<String, String> _texts = {
  'ER-1001': '邮箱或密码不正确',
  'ER-1002': '登录已过期，请重新登录',
  'ER-1003': '登录凭证无效，请重新登录',
  'ER-1005': '操作太频繁，请稍后再试',
  'ER-1006': '密码强度不够：至少 10 位，且同时包含字母与数字',
  'ER-1007': '这个邮箱已经注册过了',
  'ER-1008': '账号不可用（已封禁或无权访问）',
  'ER-1009': '这个用户名已被占用',
  'ER-1010': '验证码错误或已过期，请换一张',
  'ER-1011': '请求签名校验失败，请重新登录',
  'ER-1012': '客户端版本过旧，请升级后使用',
  'ER-2001': '找不到这台设备',
  'ER-2002': '被控端不在线',
  'ER-2003': '这台设备已被撤销，请重新注册',
  'ER-2004': '设备公钥不匹配，请重新配对',
  'ER-2006': '配对码无效',
  'ER-2012': '被控端当前没有连接码（免密模式）',
  'ER-2007': '配对已过期，请重新发起',
  'ER-2008': '对方拒绝了这次配对',
  'ER-2009': '尝试次数过多，请稍后再试',
  'ER-2010': '服务端已关闭无人值守模式',
  'ER-3009': '网络路径质量差，画面可能卡顿',
  'ER-4001': '会话不存在或已结束',
  'ER-4003': '会话状态已变化，请刷新后重试',
  'ER-4005': '被控端拒绝了这次连接',
  'ER-4006': '会话握手失败，请重试',
  'ER-5001': '缺少屏幕录制或辅助功能权限',
  'ER-5002': '未找到内置的被控端组件，请重新安装',
  'ER-9001': '出了点问题，请稍后再试',
  'ER-9008': '请求参数不合法',
  'ER-9009': '这个接口不存在（可能是版本不匹配）',
  'ER-1004': '登录状态异常，请重新登录',
  'ER-2005': '这台设备已经绑定过账号了',
  'ER-2011': '该账号下的设备数已达上限，请先移除不用的设备',
  'ER-3001': '找不到可用的连接路径，请检查双方网络',
  'ER-3002': '打洞探测超时，正在尝试中继',
  'ER-3003': '直连打洞失败，将改用中继',
  'ER-3004': '中继节点不可用，请稍后再试',
  'ER-3005': '中继拒绝了这次连接',
  'ER-3006': '当前网络不支持该地址族（IPv4/IPv6 不匹配）',
  'ER-3007': '连接与会话不匹配，请重新发起',
  'ER-3008': '数据包校验失败，连接可能被干扰',
  'ER-3010': '网络质量下降，正在切换路径',
  'ER-4002': '会话已过期',
  'ER-4004': '对方拒绝了这个连接',
  'ER-4007': '会话握手失败，请重试',
  'ER-4008': '双方版本不一致，请升级到同一版本',
  'ER-5003': '找不到要采集的显示器',
  'ER-5004': '没有可用的视频编码器',
  'ER-5005': '视频编码失败',
  'ER-5006': '没有可用的视频解码器',
  'ER-5007': '视频解码失败，正在重试',
  'ER-5008': '不支持的视频格式',
  'ER-5009': '当前画质档位不被支持',
  'ER-6001': '没有权限访问该文件',
  'ER-6002': '文件不存在',
  'ER-6003': '目标文件已存在',
  'ER-6004': '文件路径不合法',
  'ER-6005': '文件太大',
  'ER-6006': '磁盘空间不足',
  'ER-6007': '文件校验不通过，请重传',
  'ER-6008': '传输已中止',
  'ER-6009': '传输超时，请检查网络',
  'ER-6010': '数据块乱序，正在请求重传',
  'ER-7001': '剪贴板同步已关闭',
  'ER-7002': '缺少剪贴板访问权限',
  'ER-7003': '剪贴板内容过大',
  'ER-7004': '不支持的剪贴板格式',
  'ER-8001': '缺少辅助功能权限（键鼠注入需要）',
  'ER-8002': '输入注入失败',
  'ER-8003': '不支持的输入事件',
  'ER-8004': '输入太频繁，已限流',
  'ER-9002': '服务暂时不可用（存储）',
  'ER-9003': '配置有误',
  'ER-9004': '缺少必要配置',
  'ER-9006': '该功能尚未实现',
  'ER-9007': '操作已取消',
};

/// 值得让用户点「重试」的码：**同样的请求再来一次可能成功**。
///
/// 判据是「瞬时性」而不是「严重性」：
/// - **限流（1005）**：等 `retry_after` 秒就能过——这个以前漏了，
/// - 设备离线（2002）：对方可能刚上线；
/// - 编解码失败（5005、5007）：多是驱动/资源瞬时问题；
/// - 服务端临时故障（9001、9002）。
///
/// **明确不在里面**：4003（已有进行中的会话）、4006（没有权限）、
/// 1008（禁止访问）——这些重试一百次也是同样结果，
/// 给了「重试」按钮只会让用户白点。
///
/// 与服务端 `ErrorCode::retryable` 的关系：**不是同一张表**，也不该相等。
/// 服务端回答的是「调用方重试有没有意义」（所以 4003 在里面：稍后重试可能就空了），
/// 客户端回答的是「要不要给用户一个重试按钮」（4003 给了只会白点）。
/// 两张表**都必须包含 1005**——限流是最典型「等一等就好」的场景。
const Set<String> _retryable = {
  'ER-1005',
  'ER-2002',
  'ER-3001',
  'ER-3002',
  'ER-3003',
  'ER-3004',
  'ER-3005',
  'ER-3009',
  'ER-3010',
  'ER-5005',
  'ER-5007',
  'ER-9001',
  'ER-9002',
};

/// 把 ER 码翻成 [UserFacingError]。
///
/// `detail` 是服务端响应体里那个可选字段（白名单里的键）。目前只从中取
/// `retry_after=<秒>`：限流（ER-1005）靠它告诉客户端「等多久」。
/// 服务端一直在发这个值，但客户端以前从没读过——于是「请稍后再试」永远没有具体秒数。
UserFacingError describeError(String code,
    {String? requestId, String? detail}) {
  final normalized = code.trim().toUpperCase();
  final retryAfter = _parseRetryAfter(detail);
  var text = _texts[normalized] ?? '未知错误（$normalized）';
  if (retryAfter != null && normalized == 'ER-1005') {
    text = '操作太频繁，请 ${retryAfter.inSeconds} 秒后再试';
  }
  return UserFacingError(
    normalized,
    text,
    requestId: requestId,
    retryable: _retryable.contains(normalized),
    retryAfter: retryAfter,
  );
}

/// 从 detail 里抠 `retry_after=<秒>`。
///
/// 用正则而不是切分：detail 是「key=value 用空格连起来」的约定，
/// 以后可能加别的键（`attempts=`、`field=`），不能假设只有一个。
final RegExp _retryAfterPattern = RegExp(r'retry_after=(\d+)');

Duration? _parseRetryAfter(String? detail) {
  if (detail == null) return null;
  final match = _retryAfterPattern.firstMatch(detail);
  if (match == null) return null;
  final seconds = int.tryParse(match.group(1)!);
  if (seconds == null || seconds <= 0) return null;
  return Duration(seconds: seconds);
}

/// 网络层失败（连不上控制面）——与服务端返回的 ER 码区分开。
const UserFacingError offlineError = UserFacingError(
  'ER-OFFLINE',
  '连不上服务器，请检查网络后重试',
  retryable: true,
);
