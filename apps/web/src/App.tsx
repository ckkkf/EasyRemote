import { useEffect } from "react";
import { Route, Routes } from "react-router-dom";
import { Shell } from "./components/Shell";
import { ProtectedRoute } from "./components/ProtectedRoute";
import { LoginPage } from "./pages/LoginPage";
import { DevicesPage } from "./pages/DevicesPage";
import { DeviceDetailPage } from "./pages/DeviceDetailPage";
import { AdminPage } from "./pages/AdminPage";
import { SessionPage } from "./pages/SessionPage";
import { FilesPage } from "./pages/FilesPage";
import { HistoryPage } from "./pages/HistoryPage";
import { DiagnosticsPage } from "./pages/DiagnosticsPage";
import { ClipboardPage } from "./pages/ClipboardPage";
import { SettingsPage } from "./pages/SettingsPage";
import { AccountPage } from "./pages/AccountPage";
import { NotFoundPage } from "./pages/NotFoundPage";
import { useAuthStore } from "./store/auth";
import { useHealthStore } from "./store/health";
import { storedWebDevice, useWebDeviceStore } from "./store/webDevice";
import { setDeviceTokenProvider } from "./api/http";
import { useWsStore } from "./store/ws";

let bootstrapPromise: Promise<void> | null = null;

function bootstrapAuth(): Promise<void> {
  if (!bootstrapPromise) bootstrapPromise = useAuthStore.getState().init();
  return bootstrapPromise;
}

export default function App(): JSX.Element {
  const authStatus = useAuthStore((state) => state.status);
  const startPolling = useHealthStore((state) => state.startPolling);
  const webDevice = useWebDeviceStore((state) => state.record);

  useEffect(() => {
    // Session routes authenticate the calling device, not the account.
    setDeviceTokenProvider(() => storedWebDevice()?.deviceToken ?? null);
    void bootstrapAuth();
    return () => setDeviceTokenProvider(null);
  }, []);

  useEffect(() => startPolling(10_000), [startPolling]);

  useEffect(() => {
    if (authStatus === "authenticated" && webDevice) {
      useWsStore.getState().connect(webDevice.deviceId, webDevice.deviceToken);
    } else if (authStatus === "anonymous") {
      const ws = useWsStore.getState();
      if (ws.status !== "unregistered" || ws.connectedDeviceId) ws.disconnect();
    }
  }, [authStatus, webDevice]);

  return (
    <Routes>
      <Route path="/login" element={<LoginPage />} />
      {/* 运营后台独立路由：自己的登录态，不经过用户控制台的 ProtectedRoute。 */}
      <Route path="/admin" element={<AdminPage />} />
      <Route
        element={
          <ProtectedRoute>
            <Shell />
          </ProtectedRoute>
        }
      >
        <Route index element={<DevicesPage />} />
        <Route path="devices/:deviceId" element={<DeviceDetailPage />} />
        <Route path="sessions/:sessionId" element={<SessionPage />} />
        <Route path="sessions/:sessionId/files" element={<FilesPage />} />
        <Route path="history" element={<HistoryPage />} />
        <Route path="diagnostics" element={<DiagnosticsPage />} />
        <Route path="clipboard" element={<ClipboardPage />} />
        <Route path="settings" element={<SettingsPage />} />
        <Route path="account" element={<AccountPage />} />
        <Route path="*" element={<NotFoundPage />} />
      </Route>
    </Routes>
  );
}
