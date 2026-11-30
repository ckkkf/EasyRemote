import type { ButtonHTMLAttributes, InputHTMLAttributes, ReactNode, SelectHTMLAttributes } from "react";
import { Icon, type IconName } from "./Icon";
import { ApiError } from "../api/errors";

export function cx(...values: Array<string | false | null | undefined>): string {
  return values.filter(Boolean).join(" ");
}

type ButtonVariant = "primary" | "secondary" | "ghost" | "danger";
type ButtonSize = "sm" | "md" | "lg";

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  loading?: boolean;
  icon?: IconName;
}

export function Button({
  variant = "primary",
  size = "md",
  loading = false,
  icon,
  children,
  className,
  disabled,
  type = "button",
  ...rest
}: ButtonProps): JSX.Element {
  return (
    <button
      type={type}
      className={cx("btn", `btn--${variant}`, `btn--${size}`, className)}
      disabled={disabled || loading}
      aria-busy={loading || undefined}
      {...rest}
    >
      {loading ? <span className="spinner" aria-hidden="true" /> : icon ? <Icon name={icon} size={17} /> : null}
      <span>{children}</span>
    </button>
  );
}

interface CardProps {
  children: ReactNode;
  className?: string;
  as?: "section" | "div" | "article";
  "aria-labelledby"?: string;
}

export function Card({ children, className, as = "section", ...rest }: CardProps): JSX.Element {
  const Tag = as;
  return (
    <Tag className={cx("card", className)} {...rest}>
      {children}
    </Tag>
  );
}

interface SectionHeaderProps {
  title: string;
  description?: string;
  actions?: ReactNode;
  id?: string;
  level?: 2 | 3;
}

export function SectionHeader({ title, description, actions, id, level = 2 }: SectionHeaderProps): JSX.Element {
  const Heading = level === 2 ? "h2" : "h3";
  return (
    <div className="section-header">
      <div>
        <Heading id={id} className={level === 2 ? "section-title" : "section-subtitle"}>
          {title}
        </Heading>
        {description ? <p className="section-description">{description}</p> : null}
      </div>
      {actions ? <div className="section-actions">{actions}</div> : null}
    </div>
  );
}

export type BadgeTone = "neutral" | "accent" | "success" | "warning" | "danger";

export function Badge({ tone = "neutral", children }: { tone?: BadgeTone; children: ReactNode }): JSX.Element {
  return <span className={cx("badge", `badge--${tone}`)}>{children}</span>;
}

export function StatusDot({ online, label }: { online: boolean; label?: string }): JSX.Element {
  return (
    <span className={cx("status-dot", online ? "is-online" : "is-offline")}>
      <span className="status-dot__dot" aria-hidden="true" />
      <span>{label ?? (online ? "在线" : "离线")}</span>
    </span>
  );
}

interface SwitchProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label: string;
  description?: string;
  disabled?: boolean;
  id?: string;
  /** Hide the visible label while keeping it as the accessible name. */
  hideLabel?: boolean;
}

export function Switch({
  checked,
  onChange,
  label,
  description,
  disabled,
  id,
  hideLabel = false,
}: SwitchProps): JSX.Element {
  return (
    <div className={cx("switch-row", hideLabel && "switch-row--compact", disabled && "is-disabled")}>
      {hideLabel ? null : (
        <div className="switch-row__text">
          <span className="switch-row__label">{label}</span>
          {description ? <span className="switch-row__description">{description}</span> : null}
        </div>
      )}
      <button
        type="button"
        id={id}
        role="switch"
        aria-checked={checked}
        aria-label={label}
        disabled={disabled}
        className={cx("switch", checked && "is-checked")}
        onClick={() => onChange(!checked)}
      >
        <span className="switch__thumb" aria-hidden="true" />
      </button>
    </div>
  );
}

interface FieldProps {
  label: string;
  htmlFor: string;
  hint?: string;
  error?: string | null;
  children: ReactNode;
}

export function Field({ label, htmlFor, hint, error, children }: FieldProps): JSX.Element {
  return (
    <div className={cx("field", error && "has-error")}>
      <label className="field__label" htmlFor={htmlFor}>
        {label}
      </label>
      {children}
      {error ? (
        <p className="field__error" role="alert">
          {error}
        </p>
      ) : hint ? (
        <p className="field__hint">{hint}</p>
      ) : null}
    </div>
  );
}

interface TextFieldProps extends InputHTMLAttributes<HTMLInputElement> {
  label: string;
  hint?: string;
  error?: string | null;
}

export function TextField({ label, hint, error, id, className, ...rest }: TextFieldProps): JSX.Element {
  const inputId = id ?? `field-${label.replace(/\s+/g, "-")}`;
  return (
    <Field label={label} htmlFor={inputId} hint={hint} error={error}>
      <input
        id={inputId}
        className={cx("input", className)}
        aria-invalid={error ? true : undefined}
        {...rest}
      />
    </Field>
  );
}

interface SelectFieldProps extends SelectHTMLAttributes<HTMLSelectElement> {
  label: string;
  hint?: string;
  error?: string | null;
  options: Array<{ value: string; label: string; disabled?: boolean }>;
}

export function SelectField({ label, hint, error, id, options, className, ...rest }: SelectFieldProps): JSX.Element {
  const selectId = id ?? `select-${label.replace(/\s+/g, "-")}`;
  return (
    <Field label={label} htmlFor={selectId} hint={hint} error={error}>
      <select id={selectId} className={cx("input", "select", className)} {...rest}>
        {options.map((option) => (
          <option key={option.value} value={option.value} disabled={option.disabled}>
            {option.label}
          </option>
        ))}
      </select>
    </Field>
  );
}

export function ProgressBar({
  value,
  label,
  tone = "accent",
}: {
  value: number | null;
  label: string;
  tone?: "accent" | "danger";
}): JSX.Element {
  const clamped = value === null ? 0 : Math.max(0, Math.min(1, value));
  return (
    <div
      className={cx("progress", `progress--${tone}`)}
      role="progressbar"
      aria-label={label}
      aria-valuemin={0}
      aria-valuemax={100}
      aria-valuenow={value === null ? undefined : Math.round(clamped * 100)}
      aria-valuetext={value === null ? "进度未知" : `${Math.round(clamped * 100)}%`}
    >
      <span className="progress__fill" style={{ width: `${clamped * 100}%` }} />
    </div>
  );
}

export function Skeleton({ lines = 3, height = 16 }: { lines?: number; height?: number }): JSX.Element {
  return (
    <div className="skeleton-stack" aria-hidden="true">
      {Array.from({ length: lines }, (_, index) => (
        <span
          key={index}
          className="skeleton"
          style={{ height, width: index === lines - 1 ? "62%" : "100%" }}
        />
      ))}
    </div>
  );
}

export function EmptyState({
  icon = "spark",
  title,
  description,
  action,
}: {
  icon?: IconName;
  title: string;
  description?: string;
  action?: ReactNode;
}): JSX.Element {
  return (
    <div className="empty-state">
      <span className="empty-state__icon" aria-hidden="true">
        <Icon name={icon} size={26} />
      </span>
      <h3 className="empty-state__title">{title}</h3>
      {description ? <p className="empty-state__description">{description}</p> : null}
      {action ? <div className="empty-state__action">{action}</div> : null}
    </div>
  );
}

export function ErrorState({
  title = "无法加载数据",
  error,
  onRetry,
}: {
  title?: string;
  error: ApiError | Error | null;
  onRetry?: () => void;
}): JSX.Element {
  const message =
    error instanceof ApiError ? error.userMessage : error?.message ?? "未知错误";
  const code = error instanceof ApiError ? error.displayCode : null;
  const requestId = error instanceof ApiError ? error.requestId : null;
  return (
    <div className="error-state" role="alert">
      <span className="error-state__icon" aria-hidden="true">
        <Icon name="alert" size={22} />
      </span>
      <div className="error-state__body">
        <h3 className="error-state__title">{title}</h3>
        <p className="error-state__message">{message}</p>
        {(code || requestId) && (
          <p className="error-state__meta">
            {code ? <span>{code}</span> : null}
            {requestId ? <span>请求 {requestId}</span> : null}
          </p>
        )}
      </div>
      {onRetry ? (
        <Button variant="secondary" size="sm" icon="refresh" onClick={onRetry}>
          重试
        </Button>
      ) : null}
    </div>
  );
}

export function InlineNote({
  tone = "info",
  children,
}: {
  tone?: "info" | "warning" | "danger";
  children: ReactNode;
}): JSX.Element {
  return (
    <div className={cx("inline-note", `inline-note--${tone}`)}>
      <span className="inline-note__icon" aria-hidden="true">
        <Icon name={tone === "info" ? "spark" : "alert"} size={16} />
      </span>
      <div>{children}</div>
    </div>
  );
}

export function KeyValue({ label, children }: { label: string; children: ReactNode }): JSX.Element {
  return (
    <div className="kv">
      <dt className="kv__label">{label}</dt>
      <dd className="kv__value">{children}</dd>
    </div>
  );
}
