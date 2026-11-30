// 运营后台页面（P10-T3）。
//
// 默认只读：所有写操作走一个二次确认对话框；确认前按钮是 disabled。
// 与用户控制台完全分开：独立令牌、独立路由、不共享 auth store。

import { useEffect, useState } from "react";
import { adminApi, adminToken } from "../api/admin";
import type { AdminAuditRow, AdminSessionRow, AdminUserDto } from "../api/admin";
import { ApiError, toApiError } from "../api/errors";
import { Button, Card, SectionHeader, TextField } from "../components/ui";

type Tab = "sessions" | "audit" | "release" | "policy" | "user";

export function AdminPage(): JSX.Element {
  const [signedIn, setSignedIn] = useState<boolean>(() => adminToken() !== null);
  const [bootstrap, setBootstrap] = useState("");
  const [operator, setOperator] = useState("ops");
  const [tab, setTab] = useState<Tab>("sessions");
  const [sessions, setSessions] = useState<AdminSessionRow[]>([]);
  const [audit, setAudit] = useState<AdminAuditRow[]>([]);
  const [error, setError] = useState<ApiError | null>(null);
  const [busy, setBusy] = useState(false);
  const [pendingConfirm, setPendingConfirm] = useState<null | (() => Promise<void>)>(null);
  // 发布产物表单（P10-T6）：服务端会校验版本号与 sha256 格式。
  // 用户查询与封禁（P10-T2）：运营最常用的两个动作。
  const [userQuery, setUserQuery] = useState("");
  const [user, setUser] = useState<AdminUserDto | null>(null);
  // 版本策略表单（P10-T5）。
  const [policy, setPolicy] = useState({
    platform: "macos",
    min_supported_version: "",
    latest_version: "",
    rollout_percent: "100",
  });
  // 运行期开关（P10-T2）：无人值守的全局闸门。
  const [unattended, setUnattended] = useState(true);
  const [release, setRelease] = useState({
    platform: "macos",
    version: "",
    url: "",
    sha256: "",
    signature: "",
    notes_url: "",
  });

  const load = async () => {
    setBusy(true);
    setError(null);
    try {
      if (tab === "sessions") setSessions((await adminApi.sessions()).items);
      else if (tab === "audit") setAudit((await adminApi.audit()).items);
      // release 标签只放表单，没有列表要拉。
    } catch (err) {
      setError(err instanceof ApiError ? err : toApiError(err));
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    if (signedIn) void load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [signedIn, tab]);

  const signIn = async () => {
    setBusy(true);
    setError(null);
    try {
      await adminApi.login(bootstrap, operator);
      setSignedIn(true);
      setBootstrap("");
    } catch (err) {
      setError(err instanceof ApiError ? err : toApiError(err));
    } finally {
      setBusy(false);
    }
  };

  // 写操作统一走这里：先挂起，等用户点确认。
  const requestWrite = (action: () => Promise<void>) => setPendingConfirm(() => action);

  const runConfirmed = async () => {
    const action = pendingConfirm;
    setPendingConfirm(null);
    if (!action) return;
    setBusy(true);
    try {
      await action();
      await load();
    } catch (err) {
      setError(err instanceof ApiError ? err : toApiError(err));
    } finally {
      setBusy(false);
    }
  };

  if (!signedIn) {
    return (
      <div className="admin">
        <Card>
          <SectionHeader title="运营登录" description="用引导令牌换一枚 30 分钟的运营令牌" />
          <TextField
            label="引导令牌"
            id="bootstrap"
            type="password"
            value={bootstrap}
            onChange={(event) => setBootstrap(event.target.value)}
          />
          <TextField
            label="操作者"
            id="operator"
            value={operator}
            onChange={(event) => setOperator(event.target.value)}
          />
          <Button onClick={signIn} loading={busy} disabled={bootstrap.trim().length === 0}>
            进入后台
          </Button>
          {error ? <p className="error">{error.message}</p> : null}
        </Card>
      </div>
    );
  }

  return (
    <div className="admin">
      <SectionHeader
        title="运营后台"
        description="默认只读；写操作需要二次确认，且全部留痕"
        actions={
          <Button
            onClick={() => {
              adminApi.logout();
              setSignedIn(false);
            }}
          >
            退出
          </Button>
        }
      />

      <div className="tabs">
        <Button onClick={() => setTab("sessions")} disabled={tab === "sessions"}>
          会话
        </Button>
        <Button onClick={() => setTab("audit")} disabled={tab === "audit"}>
          审计
        </Button>
        <Button onClick={() => setTab("release")} disabled={tab === "release"}>
          发布产物
        </Button>
        <Button onClick={() => setTab("policy")} disabled={tab === "policy"}>
          版本与开关
        </Button>
        <Button onClick={() => setTab("user")} disabled={tab === "user"}>
          用户
        </Button>
      </div>

      {error ? <p className="error">{error.message}</p> : null}

      {tab === "sessions" ? (
        <Card>
          <SectionHeader title="全部会话" description={`${sessions.length} 条`} />
          <ul className="admin-list">
            {sessions.map((row) => (
              <li key={row.id}>
                <code>{row.id}</code>
                <span>{row.state}</span>
                <Button
                  disabled={busy}
                  onClick={() =>
                    requestWrite(async () => {
                      await adminApi.revokeDevice(row.host_device_id, { confirmed: true });
                    })
                  }
                >
                  撤销被控端
                </Button>
              </li>
            ))}
          </ul>
        </Card>
      ) : tab === "user" ? (
        <Card>
          <SectionHeader title="按 ID 查用户" description="封禁后该账号所有令牌立即失效" />
          <div className="admin-form">
            <TextField
              label="用户 ID"
              value={userQuery}
              onChange={(event) => setUserQuery(event.target.value)}
            />
          </div>
          <Button
            disabled={busy || !userQuery.trim()}
            onClick={async () => {
              setBusy(true);
              setError(null);
              try {
                setUser(await adminApi.user(userQuery.trim()));
              } catch (err) {
                setError(err instanceof ApiError ? err : toApiError(err));
                setUser(null);
              } finally {
                setBusy(false);
              }
            }}
          >
            查询
          </Button>

          {user ? (
            <>
              <ul className="admin-list">
                <li>
                  <code>{user.id}</code>
                  <span>{user.email}</span>
                  <span>{user.status}</span>
                </li>
              </ul>
              <Button
                disabled={busy}
                onClick={() =>
                  requestWrite(async () => {
                    const action = user.status === "banned" ? "unban" : "ban";
                    await adminApi.setUserStatus(user.id, action, { confirmed: true });
                    setUser({ ...user, status: action === "ban" ? "banned" : "active" });
                  })
                }
              >
                {user.status === "banned" ? "解封" : "封禁"}
              </Button>
            </>
          ) : null}
        </Card>
      ) : tab === "policy" ? (
        <>
          <Card>
            <SectionHeader
              title="版本策略"
              description="低于下限的客户端会被拒绝（426）；灰度按确定性哈希分流"
            />
            <div className="admin-form">
              <TextField
                label="平台（macos / windows / android，或 *）"
                value={policy.platform}
                onChange={(event) => setPolicy({ ...policy, platform: event.target.value })}
              />
              <TextField
                label="最低支持版本（x.y.z）"
                value={policy.min_supported_version}
                onChange={(event) => setPolicy({ ...policy, min_supported_version: event.target.value })}
              />
              <TextField
                label="最新版本（x.y.z）"
                value={policy.latest_version}
                onChange={(event) => setPolicy({ ...policy, latest_version: event.target.value })}
              />
              <TextField
                label="灰度百分比（0-100）"
                value={policy.rollout_percent}
                onChange={(event) => setPolicy({ ...policy, rollout_percent: event.target.value })}
              />
            </div>
            <Button
              disabled={busy}
              onClick={() =>
                requestWrite(async () => {
                  await adminApi.publishVersion(
                    {
                      platform: policy.platform,
                      min_supported_version: policy.min_supported_version,
                      latest_version: policy.latest_version,
                      rollout_percent: Number(policy.rollout_percent),
                    },
                    { confirmed: true },
                  );
                })
              }
            >
              发布策略
            </Button>
          </Card>

          <Card>
            <SectionHeader
              title="运行期开关"
              description="一键关掉无人值守：已开启的设备下一次建会话就要人工批准"
            />
            <p>
              无人值守：<strong>{unattended ? "允许" : "已关闭"}</strong>
            </p>
            <Button
              disabled={busy}
              onClick={() =>
                requestWrite(async () => {
                  await adminApi.setSwitch("unattended_allowed", !unattended, { confirmed: true });
                  setUnattended(!unattended);
                })
              }
            >
              {unattended ? "关闭无人值守" : "恢复无人值守"}
            </Button>
          </Card>
        </>
      ) : tab === "release" ? (
        <Card>
          <SectionHeader
            title="发布更新产物"
            description="写入后客户端按灰度比例看到更新；签名用发布私钥（Ed25519）"
          />
          <div className="admin-form">
            {(
              [
                ["platform", "平台（macos / windows / android）"],
                ["version", "版本号（x.y.z）"],
                ["url", "下载地址"],
                ["sha256", "SHA-256（64 位十六进制）"],
                ["signature", "签名（base64）"],
                ["notes_url", "更新说明地址（可选）"],
              ] as const
            ).map(([field, label]) => (
              <TextField
                key={field}
                label={label}
                value={release[field]}
                onChange={(event) => setRelease({ ...release, [field]: event.target.value })}
              />
            ))}
          </div>
          <Button
            disabled={busy}
            onClick={() =>
              requestWrite(async () => {
                await adminApi.publishRelease(
                  {
                    platform: release.platform,
                    version: release.version,
                    url: release.url,
                    sha256: release.sha256,
                    signature: release.signature,
                    notes_url: release.notes_url.trim() || null,
                  },
                  { confirmed: true },
                );
                setRelease({ ...release, version: "", url: "", sha256: "", signature: "", notes_url: "" });
              })
            }
          >
            发布
          </Button>
        </Card>
      ) : (
        <Card>
          <SectionHeader title="审计" description={`${audit.length} 条`} />
          <ul className="admin-list">
            {audit.map((row) => (
              <li key={row.id}>
                <code>{row.action}</code>
                <span>{row.target ?? "-"}</span>
                <time>{new Date(row.at).toLocaleString()}</time>
              </li>
            ))}
          </ul>
        </Card>
      )}

      {pendingConfirm ? (
        <div className="confirm" role="dialog" aria-label="确认操作">
          <p>这是一次写操作，确认执行？</p>
          <Button onClick={runConfirmed}>确认</Button>
          <Button onClick={() => setPendingConfirm(null)}>取消</Button>
        </div>
      ) : null}
    </div>
  );
}
