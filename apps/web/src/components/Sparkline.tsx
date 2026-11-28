import { DASH } from "../lib/format";

interface SparklineProps {
  values: number[];
  label: string;
  format?: (value: number) => string;
  height?: number;
  tone?: "accent" | "danger";
}

/**
 * Minimal SVG line chart for real measurements only. An empty series renders
 * an em dash instead of an axis, so the operator never reads a flat line as
 * "zero latency".
 */
export function Sparkline({ values, label, format, height = 96, tone = "accent" }: SparklineProps): JSX.Element {
  const fmt = format ?? ((value: number) => value.toFixed(1));
  if (values.length === 0) {
    return (
      <div className="sparkline sparkline--empty" role="img" aria-label={`${label}：暂无数据`}>
        <span className="sparkline__dash">{DASH}</span>
        <span className="sparkline__hint">等待采样</span>
      </div>
    );
  }

  const width = 320;
  const padding = 6;
  const min = Math.min(...values);
  const max = Math.max(...values);
  const span = max - min || 1;
  const step = values.length > 1 ? (width - padding * 2) / (values.length - 1) : 0;
  const points = values.map((value, index) => {
    const x = padding + index * step;
    const y = height - padding - ((value - min) / span) * (height - padding * 2);
    return [x, y] as const;
  });
  const line = points.map(([x, y]) => `${x.toFixed(1)},${y.toFixed(1)}`).join(" ");
  const area = `${padding},${height - padding} ${line} ${width - padding},${height - padding}`;
  const latest = values[values.length - 1] ?? 0;

  return (
    <figure className="sparkline">
      <svg
        viewBox={`0 0 ${width} ${height}`}
        preserveAspectRatio="none"
        role="img"
        aria-label={`${label}：最新 ${fmt(latest)}，共 ${values.length} 个采样，最低 ${fmt(min)}，最高 ${fmt(max)}`}
      >
        <defs>
          <linearGradient id={`spark-${tone}`} x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor={tone === "danger" ? "#ff7a8a" : "#5B8CFF"} stopOpacity="0.32" />
            <stop offset="100%" stopColor={tone === "danger" ? "#ff7a8a" : "#5B8CFF"} stopOpacity="0" />
          </linearGradient>
        </defs>
        <polygon points={area} fill={`url(#spark-${tone})`} />
        <polyline
          points={line}
          fill="none"
          stroke={tone === "danger" ? "#ff7a8a" : "#5B8CFF"}
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
          vectorEffect="non-scaling-stroke"
        />
      </svg>
      <figcaption className="sparkline__caption">
        <span>{fmt(latest)}</span>
        <span className="sparkline__range">
          {fmt(min)} – {fmt(max)}
        </span>
      </figcaption>
    </figure>
  );
}
