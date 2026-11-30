// 全屏远控页（P8-T3）。
//
// 页面不自己解码：画面来自原生纹理（`textureId`），由 Rust 侧的解码器投递。
// 没有纹理 id 时显示「等待首帧」而不是黑屏——用户必须能区分「还没出画面」和「坏了」。

// ignore: deprecated_member_use
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

/// 一帧统计（由宿主注入）。
class RemoteStats {
  const RemoteStats({
    this.fps = 0,
    this.latencyMs = 0,
    this.droppedFrames = 0,
    this.pathKind,
  });

  final double fps;
  final double latencyMs;
  final int droppedFrames;

  /// 服务端上报的连接路径：`p2p`（直连）/ `relay`（中继）/ null（还没上报）。
  ///
  /// 用户很在意这个：中继虽然能连上，但延迟和画质都会明显差一截。
  /// 以前服务端在 `SessionDto.path_kind` 里给了，客户端没显示——用户只能
  /// 靠「怎么这么卡」自己猜。
  final String? pathKind;

  /// 路径标签；`null` 表示还不知道，不显示。
  String? get pathLabel {
    switch (pathKind) {
      case 'p2p':
        return '直连';
      case 'relay':
        return '中继';
      default:
        return null;
    }
  }
}

/// 输入事件（鼠标/键盘），交给宿主转成 HID 上报。
class RemoteInput {
  const RemoteInput({required this.kind, this.x = 0, this.y = 0, this.keyCode});

  final String kind;
  final double x;
  final double y;
  final int? keyCode;

  @override
  String toString() => 'RemoteInput($kind, $x, $y, keyCode: $keyCode)';
}

class RemotePage extends StatefulWidget {
  const RemotePage({
    super.key,
    this.textureId,
    this.stats = const RemoteStats(),
    this.onInput,
    this.onToggleFullscreen,
    this.onExit,
  });

  /// 原生纹理 id；为空表示首帧还没到。
  final int? textureId;
  final RemoteStats stats;
  final void Function(RemoteInput)? onInput;
  final void Function(bool fullscreen)? onToggleFullscreen;

  /// 用户点「结束会话」。页面自己不做导航——谁来收尾（结束会话 + 返回）
  /// 由上层决定，这样能在 widget 测试里直接验「点得到」。
  final void Function()? onExit;

  @override
  State<RemotePage> createState() => _RemotePageState();
}

class _RemotePageState extends State<RemotePage> {
  bool _fullscreen = false;
  bool _showStats = false;

  Future<void> _toggleFullscreen() async {
    final next = !_fullscreen;
    setState(() => _fullscreen = next);
    widget.onToggleFullscreen?.call(next);
    await SystemChrome.setEnabledSystemUIMode(
      next ? SystemUiMode.immersiveSticky : SystemUiMode.edgeToEdge,
    );
  }

  void _emit(RemoteInput input) => widget.onInput?.call(input);

  @override
  Widget build(BuildContext context) {
    final textureId = widget.textureId;
    return Scaffold(
      backgroundColor: Colors.black,
      body: Stack(
        children: [
          Positioned.fill(
            child: textureId == null
                ? const Center(
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        SizedBox(
                          width: 28,
                          height: 28,
                          child: CircularProgressIndicator(strokeWidth: 2),
                        ),
                        SizedBox(height: 12),
                        Text(
                          '等待首帧…',
                          key: Key('remote-waiting'),
                          style: TextStyle(color: Colors.white70),
                        ),
                      ],
                    ),
                  )
                : MouseRegion(
                    onHover: (event) => _emit(
                      RemoteInput(
                        kind: 'move',
                        x: event.localPosition.dx,
                        y: event.localPosition.dy,
                      ),
                    ),
                    child: Listener(
                      onPointerDown: (event) => _emit(
                        RemoteInput(
                          kind: 'button_down',
                          x: event.localPosition.dx,
                          y: event.localPosition.dy,
                        ),
                      ),
                      onPointerUp: (event) => _emit(
                        RemoteInput(
                          kind: 'button_up',
                          x: event.localPosition.dx,
                          y: event.localPosition.dy,
                        ),
                      ),
                      child: Texture(textureId: textureId),
                    ),
                  ),
          ),
          // 连接路径始终可见：中继和直连的体验差很多，用户不该为了看它去开统计。
          if (widget.stats.pathLabel != null)
            Positioned(
              top: 12,
              left: 0,
              right: 0,
              child: Center(
                child: Container(
                  key: const Key('remote-path'),
                  padding:
                      const EdgeInsets.symmetric(horizontal: 8, vertical: 2),
                  decoration: BoxDecoration(
                    color: widget.stats.pathKind == 'relay'
                        ? Colors.orange
                        : Colors.green,
                    borderRadius: BorderRadius.circular(10),
                  ),
                  child: Text(
                    widget.stats.pathLabel!,
                    style: const TextStyle(color: Colors.white, fontSize: 12),
                  ),
                ),
              ),
            ),
          if (_showStats)
            Positioned(
              left: 12,
              top: 12,
              child: Container(
                key: const Key('remote-stats'),
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
                color: Colors.black54,
                child: Text(
                  '${widget.stats.fps.toStringAsFixed(0)} fps · '
                  '${widget.stats.latencyMs.toStringAsFixed(0)} ms · '
                  '丢帧 ${widget.stats.droppedFrames}',
                  style: const TextStyle(color: Colors.white, fontSize: 12),
                ),
              ),
            ),
          Positioned(
            left: 12,
            top: 12,
            child: Row(
              children: [
                IconButton(
                  key: const Key('end-session'),
                  tooltip: '结束会话',
                  onPressed: widget.onExit,
                  icon: const Icon(Icons.close, color: Colors.white),
                ),
                if (widget.onInput == null)
                  // 输入通道没接通时**明确说出来**：静默吞掉用户的每次点击
                  // 比报错更难查（见 G35）。
                  Container(
                    key: const Key('input-not-wired'),
                    margin: const EdgeInsets.only(left: 4),
                    padding:
                        const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
                    color: Colors.orange.shade900,
                    child: const Text(
                      '输入通道未接通（G35）：鼠标键盘事件不会发到被控端',
                      style: TextStyle(color: Colors.white, fontSize: 12),
                    ),
                  ),
              ],
            ),
          ),
          Positioned(
            right: 12,
            top: 12,
            child: Row(
              children: [
                IconButton(
                  key: const Key('toggle-stats'),
                  tooltip: '帧率与延迟',
                  onPressed: () => setState(() => _showStats = !_showStats),
                  icon: const Icon(Icons.speed, color: Colors.white),
                ),
                IconButton(
                  key: const Key('toggle-fullscreen'),
                  tooltip: _fullscreen ? '退出全屏' : '全屏',
                  onPressed: _toggleFullscreen,
                  icon: Icon(
                    _fullscreen ? Icons.fullscreen_exit : Icons.fullscreen,
                    color: Colors.white,
                  ),
                ),
              ],
            ),
          ),
        ],
      ),
    );
  }
}
