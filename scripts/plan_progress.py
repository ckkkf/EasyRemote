#!/usr/bin/env python3
"""统计 docs/plan/development-master-plan.md 的任务勾选率，并校验进度表。

用法：
    python3 scripts/plan_progress.py            # 打印各阶段勾选率
    python3 scripts/plan_progress.py --check    # 校验 0.1 表与勾选是否一致（CI 用）

退出码：0 一致；1 不一致（偏差超过 0.5 个百分点）。
"""
import sys
import pathlib

DEFAULT_PLAN = "docs/plan/development-master-plan.md"
# 以前是 5.0：允许表里的 % 与勾选率差 5 个点。结果是 8 个阶段的表里写着 95%
# 而实际勾选率是 100%——「95%」本来是「任务做完但 Gate 待验收」的意思，
# 可 Gate 状态已经有「🟢 待验收」这一列在表达，% 再写一遍就成了第二个事实来源。
# 现在 % 一律等于勾选率，容差收到 0.5——只够容纳「8/14 = 57.14 写成 57」这种取整，
# 容不下「100 写成 95」那种漂移。
TOLERANCE = 0.5


def load_plan(argv):
    args = [a for a in argv[1:] if not a.startswith("--")]
    path = pathlib.Path(args[0] if args else DEFAULT_PLAN)
    return path, "--check" in argv


def count_tasks(text):
    phase = None
    stats = {}
    order = []
    for line in text.splitlines():
        if line.startswith("### P") and len(line) > 5 and line[5].isdigit():
            phase = line[4:].split()[0]
            if phase not in stats:
                stats[phase] = [0, 0]
                order.append(phase)
            continue
        if phase is None:
            continue
        if line.startswith("- [x]") or line.startswith("- [X]"):
            stats[phase][0] += 1
            stats[phase][1] += 1
        elif line.startswith("- [ ]"):
            stats[phase][1] += 1
    return stats, order


def declared_progress(text):
    declared = {}
    for line in text.splitlines():
        if not line.startswith("| P") or "|" not in line:
            continue
        cells = [c.strip() for c in line.split("|")]
        if len(cells) > 6 and cells[6].endswith("%"):
            try:
                declared[cells[1]] = float(cells[6].rstrip("%"))
            except ValueError:
                continue
    return declared


def row(cells, widths):
    out = ""
    for cell, width in zip(cells, widths):
        out += str(cell).ljust(width)
    return out.rstrip()


def main():
    path, check = load_plan(sys.argv)
    if not path.exists():
        print("plan not found: " + str(path))
        return 2
    text = path.read_text(encoding="utf-8")
    stats, order = count_tasks(text)
    declared = declared_progress(text)

    widths = [7, 6, 7, 9, 8]
    print(str(path))
    print(row(["phase", "done", "total", "pct", "table"], widths))
    bad = 0
    for phase in order:
        done, total = stats[phase]
        pct = 100.0 * done / total if total else 0.0
        shown = declared.get(phase)
        line = row([phase, done, total, str(round(pct)) + "%", str(shown)], widths)
        if check and shown is not None and abs(shown - pct) > TOLERANCE:
            line += "  <-- mismatch"
            bad += 1
        print(line)

    overall_done = sum(v[0] for v in stats.values())
    overall_total = sum(v[1] for v in stats.values())
    overall = 100.0 * overall_done / overall_total if overall_total else 0.0
    print("overall: " + str(overall_done) + "/" + str(overall_total) + " tasks = " + str(round(overall)) + "%")

    if check and bad:
        print("progress table mismatch in " + str(bad) + " phase(s); update section 0.1")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
