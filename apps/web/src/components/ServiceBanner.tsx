import { useHealthStore } from "../store/health";
import { Button } from "./ui";
import { DEFAULT_API_ORIGIN } from "../lib/constants";

export function ServiceBanner(): JSX.Element | null {
  const status = useHealthStore((state) => state.status);
  const health = useHealthStore((state) => state.health);
  const error = useHealthStore((state) => state.error);
  const check = useHealthStore((state) => state.check);

  if (status === "ok" || status === "unknown" || status === "checking") return null;

  const unreachable = status === "unreachable";
  return (
    <div className={`service-banner service-banner--${unreachable ? "offline" : "degraded"}`} role="status">
      <span className="service-banner__pulse" aria-hidden="true" />
      <div className="service-banner__text">
        <strong>{unreachable ? "控制面服务不可用" : "控制面服务降级"}</strong>
        <span>
          {unreachable
            ? `无法连接 ${DEFAULT_API_ORIGIN}，页面数据将保持为空并标注“不可用”。`
            : `已连接，但健康检查返回异常：${health?.status ?? "unknown"}。`}
          {error ? `（${error.displayCode}）` : null}
        </span>
      </div>
      <Button size="sm" variant="secondary" icon="refresh" onClick={() => void check()}>
        重新检测
      </Button>
    </div>
  );
}
