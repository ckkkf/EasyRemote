import type { ReactNode } from "react";
import { Navigate, useLocation } from "react-router-dom";
import { useAuthStore } from "../store/auth";
import { Skeleton } from "./ui";

export function Splash(): JSX.Element {
  return (
    <div className="splash" role="status" aria-live="polite">
      <div className="splash__card">
        <span className="splash__mark" aria-hidden="true" />
        <p>正在恢复会话…</p>
        <Skeleton lines={2} />
      </div>
    </div>
  );
}

export function ProtectedRoute({ children }: { children: ReactNode }): JSX.Element {
  const status = useAuthStore((state) => state.status);
  const location = useLocation();

  if (status === "booting") return <Splash />;
  if (status === "anonymous") {
    return <Navigate to="/login" replace state={{ from: `${location.pathname}${location.search}` }} />;
  }
  return <>{children}</>;
}
