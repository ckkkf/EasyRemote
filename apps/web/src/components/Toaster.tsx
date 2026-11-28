import { useToastStore } from "../store/toasts";
import { Icon } from "./Icon";

export function Toaster(): JSX.Element {
  const items = useToastStore((state) => state.items);
  const dismiss = useToastStore((state) => state.dismiss);

  return (
    <div className="toaster" role="region" aria-label="通知">
      <div aria-live="polite" aria-atomic="false" className="toaster__stack">
        {items.map((item) => (
          <div key={item.id} className={`toast toast--${item.tone}`} role="status">
            <span className="toast__icon" aria-hidden="true">
              <Icon
                name={item.tone === "error" ? "alert" : item.tone === "success" ? "check" : "spark"}
                size={17}
              />
            </span>
            <div className="toast__body">
              <p className="toast__title">{item.title}</p>
              {item.description ? <p className="toast__description">{item.description}</p> : null}
            </div>
            <button
              type="button"
              className="icon-button icon-button--sm"
              onClick={() => dismiss(item.id)}
              aria-label={`关闭通知：${item.title}`}
            >
              <Icon name="close" size={14} />
            </button>
          </div>
        ))}
      </div>
    </div>
  );
}
