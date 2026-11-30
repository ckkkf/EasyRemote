#!/usr/bin/env python3
"""把长跑数据整理成一段可粘贴的报告（§11 用）。

读三个文件：
  /tmp/er-soak-rss.csv     每 15 秒一行 `秒,RSS_MB`
  /tmp/er-soak-load.log    压测端输出（含 `alive=1000/1000` 探活）
  /tmp/er-soak-server.log  服务端日志（只数 error/panic）

为什么单独写一个脚本：8 小时长跑只跑一次，但**读数的方式**每次都一样。
手抄数字进报告容易抄错，而且没法复核。跑这个脚本，谁都能重现同一组数字。

用法：python3 scripts/soak-summary.py [csv路径]
"""
import pathlib
import re
import statistics
import sys


def read_rss(path: pathlib.Path):
    rows = [line.split(',') for line in path.read_text().strip().split('\n')[1:] if line]
    points = [(int(t), int(m)) for t, m in rows if m not in ('DEAD', '')]
    return points


def last_probe_seconds(path: pathlib.Path) -> int:
    """压测端最后一条探活里的 t= 值（秒）。用来判断「跑到哪了」。"""
    if not path.exists():
        return 0
    found = re.findall(r't=(\d+)s', path.read_text(errors='ignore'))
    return max((int(v) for v in found), default=0)


def read_probes(path: pathlib.Path):
    """探活行：`t=660s alive=1000/1000`。"""
    if not path.exists():
        return []
    text = path.read_text(errors='ignore')
    return re.findall(r'alive=(\d+)/(\d+)', text)


def count_levels(path: pathlib.Path):
    """数 error/panic 与 warn 的条数。

    只数 error 会让人以为「日志干净」，但 WARN 里可能有真东西
    （启动时 Postgres 侧连接被终止、连接池取连接超过慢阈值）。
    两个数都报，读者自己判断。
    """
    if not path.exists():
        return 0, 0
    text = path.read_text(errors='ignore')
    errors = len(re.findall(r'\b(error|panic)\b', text, re.IGNORECASE))
    warns = len(re.findall(r'\bWARN\b', text))
    return errors, warns


def main() -> int:
    csv = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else '/tmp/er-soak-rss.csv')
    if not csv.exists():
        print(f'找不到 {csv}')
        return 1
    points = read_rss(csv)
    if not points:
        print('CSV 里没有有效采样')
        return 1
    mb = [m for _, m in points]
    minutes = points[-1][0] // 60
    print('## 采样')
    print(f'- 采样点 **{len(points)}**，跨度 **{minutes} 分钟**（{minutes // 60} 小时 {minutes % 60} 分）')
    print(f'- RSS 最小 **{min(mb)} MB** / 中位 **{int(statistics.median(mb))} MB** / 最大 **{max(mb)} MB**')
    half = len(mb) // 2
    print(f'- 前半均值 **{statistics.mean(mb[:half]):.1f} MB**，后半均值 **{statistics.mean(mb[half:]):.1f} MB**')
    print('')
    print('## 每小时起点')
    seen = set()
    for t, m in points:
        hour = t // 3600
        if hour not in seen:
            seen.add(hour)
            print(f'- 第 {hour + 1} 小时：{m} MB')
    print('')
    probes = read_probes(pathlib.Path('/tmp/er-soak-load.log'))
    if probes:
        ok = sum(1 for alive, total in probes if alive == total)
        print('## 探活')
        elapsed = last_probe_seconds(pathlib.Path('/tmp/er-soak-load.log'))
        print(f'- **{len(probes)}** 次探活，其中 **{ok}** 次全部在线')
        print(f'- 探活阶段已跑到 **t={elapsed}s**（{elapsed // 60} 分钟）')
        if ok != len(probes):
            print(f'- ⚠️ 有 {len(probes) - ok} 次没全绿，需要看日志')
    else:
        print('## 探活')
        print('- 还没进入探活阶段（或日志不在 /tmp/er-soak-load.log）')
    print('')
    errors, warns = count_levels(pathlib.Path('/tmp/er-soak-server.log'))
    print('## 服务端日志')
    print(f'- error/panic 行数：**{errors}**')
    print(f'- WARN 行数：**{warns}**（非零不代表出错，但要看一眼是什么）')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
