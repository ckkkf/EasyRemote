import { sessionPhaseLabel, type SessionPhase } from "../lib/sessionMachine";

const STEPS = ["请求中", "等待批准", "建立中", "已连接", "断开"] as const;

function stepIndex(phase: SessionPhase): number {
  switch (phase) {
    case "idle":
      return -1;
    case "requesting":
      return 0;
    case "awaiting_approval":
      return 1;
    case "connecting":
      return 2;
    case "connected":
      return 3;
    default:
      return 4;
  }
}

export function SessionPhaseStepper({ phase }: { phase: SessionPhase }): JSX.Element {
  const current = stepIndex(phase);
  const terminalLabel =
    phase === "rejected" ? "已被拒绝" : phase === "failed" ? "连接失败" : phase === "disconnected" ? "断开" : null;

  return (
    <ol className="stepper" aria-label={`会话状态：${sessionPhaseLabel(phase)}`}>
      {STEPS.map((step, index) => {
        const state = index < current ? "done" : index === current ? "current" : "todo";
        const label = index === 4 && terminalLabel ? terminalLabel : step;
        const tone = index === 4 && (phase === "rejected" || phase === "failed") ? "danger" : state;
        return (
          <li
            key={step}
            className={`stepper__step stepper__step--${tone}`}
            aria-current={index === current ? "step" : undefined}
          >
            <span className="stepper__dot" aria-hidden="true">
              {index < current ? "✓" : index + 1}
            </span>
            <span className="stepper__label">{label}</span>
          </li>
        );
      })}
    </ol>
  );
}
