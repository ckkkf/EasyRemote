import type { SessionMode, SessionPermissions } from "../api/types";
import {
  applyPermissionToggle,
  PERMISSION_META,
  validatePermissions,
} from "../lib/permissions";
import { InlineNote } from "./ui";

interface PermissionPickerProps {
  value: SessionPermissions;
  mode: SessionMode;
  onChange: (next: SessionPermissions) => void;
  disabled?: boolean;
}

export function PermissionPicker({ value, mode, onChange, disabled }: PermissionPickerProps): JSX.Element {
  const validation = validatePermissions(value, mode);
  return (
    <fieldset className="permission-picker" disabled={disabled}>
      <legend className="permission-picker__legend">授予对方的权限</legend>
      <div className="permission-picker__grid">
        {PERMISSION_META.map((meta) => {
          const checked = value[meta.key];
          const lockedOff = meta.key === "files_write" && !value.files;
          return (
            <label
              key={meta.key}
              className={`permission-item${checked ? " is-checked" : ""}${lockedOff ? " is-locked" : ""}`}
            >
              <input
                type="checkbox"
                checked={checked}
                disabled={disabled || lockedOff}
                onChange={(event) => onChange(applyPermissionToggle(value, meta.key, event.target.checked))}
              />
              <span className="permission-item__body">
                <span className="permission-item__head">
                  {meta.label}
                  {meta.sensitive ? <span className="permission-item__sensitive">敏感</span> : null}
                </span>
                <span className="permission-item__description">{meta.description}</span>
              </span>
            </label>
          );
        })}
      </div>
      {!validation.ok ? (
        <InlineNote tone="warning">{validation.problems.join("；")}</InlineNote>
      ) : null}
    </fieldset>
  );
}
