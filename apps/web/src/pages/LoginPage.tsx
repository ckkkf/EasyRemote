import { useEffect, useMemo, useState } from "react";
import { Navigate, useLocation, useNavigate } from "react-router-dom";
import { ApiError, toApiError } from "../api/errors";
import { authApi } from "../api/client";
import type { CaptchaDto } from "../api/types";
import { useAuthStore } from "../store/auth";
import { useHealthStore } from "../store/health";
import { Button, Card, InlineNote, TextField } from "../components/ui";
import { Icon } from "../components/Icon";

type Mode = "login" | "register";

interface FormErrors {
  email?: string;
  password?: string;
  displayName?: string;
  confirm?: string;
  captcha?: string;
}

const EMAIL_RE = /^[^@\s]+@[^@\s]+\.[^@\s]+$/;

function passwordProblem(password: string): string | undefined {
  if (password.length === 0) return "请输入密码";
  if (password.length < 10) return "密码至少 10 位（ER-1006）";
  if (!/[A-Za-z]/.test(password) || !/\d/.test(password)) return "密码需同时包含字母与数字（ER-1006）";
  return undefined;
}

export function LoginPage(): JSX.Element {
  const status = useAuthStore((state) => state.status);
  const pending = useAuthStore((state) => state.pending);
  const login = useAuthStore((state) => state.login);
  const register = useAuthStore((state) => state.register);
  const navigate = useNavigate();
  const location = useLocation();
  const healthStatus = useHealthStore((state) => state.status);
  const checkHealth = useHealthStore((state) => state.check);

  const [mode, setMode] = useState<Mode>("login");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [displayName, setDisplayName] = useState("");
  const [confirm, setConfirm] = useState("");
  const [errors, setErrors] = useState<FormErrors>({});
  const [formError, setFormError] = useState<ApiError | null>(null);
  const [captcha, setCaptcha] = useState<CaptchaDto | null>(null);
  const [captchaCode, setCaptchaCode] = useState("");

  const from = useMemo(() => {
    const state = location.state as { from?: string } | null;
    return state?.from && state.from !== "/login" ? state.from : "/";
  }, [location.state]);

  const refreshCaptcha = async () => {
    try {
      setCaptcha(await authApi.captcha());
      setCaptchaCode("");
    } catch {
      // 服务端没开验证码或暂时不可用时，退回「无验证码」表单。
      setCaptcha(null);
    }
  };

  useEffect(() => {
    void refreshCaptcha();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    setFormError(null);
    setErrors({});
  }, [mode]);

  if (status === "authenticated") return <Navigate to={from} replace />;

  const switchMode = (next: Mode) => {
    setMode(next);
    setPassword("");
    setConfirm("");
  };

  const onTabKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "ArrowRight" || event.key === "ArrowLeft") {
      event.preventDefault();
      switchMode(mode === "login" ? "register" : "login");
      const target = document.getElementById(mode === "login" ? "tab-register" : "tab-login");
      target?.focus();
    }
  };

  const validate = (): boolean => {
    const next: FormErrors = {};
    if (!EMAIL_RE.test(email.trim())) next.email = "请输入有效的邮箱地址";
    const problem = passwordProblem(password);
    if (problem) next.password = problem;
    if (mode === "register") {
      if (displayName.trim().length === 0) next.displayName = "请输入显示名称";
      if (confirm !== password) next.confirm = "两次输入的密码不一致";
    }
    if (captcha && captchaCode.trim().length === 0) next.captcha = "请输入图形验证码";
    setErrors(next);
    return Object.keys(next).length === 0;
  };

  const onSubmit = async (event: React.FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    setFormError(null);
    if (!validate()) return;
    const answer = captcha ? { id: captcha.captcha_id, code: captchaCode.trim() } : undefined;
    try {
      if (mode === "login") await login(email.trim(), password, answer);
      else await register(email.trim(), password, displayName.trim(), answer);
      navigate(from, { replace: true });
    } catch (err) {
      const apiError = err instanceof ApiError ? err : toApiError(err);
      setFormError(apiError);
      // 验证码一次性：失败后必须换一张。
      if (captcha) void refreshCaptcha();
    }
  };

  const offline = healthStatus === "unreachable";

  return (
    <div className="auth">
      <section className="auth__brand" aria-label="EasyRemote 简介">
        <div className="auth__orb auth__orb--one" aria-hidden="true" />
        <div className="auth__orb auth__orb--two" aria-hidden="true" />
        <div className="auth__brand-inner">
          <span className="auth__logo" aria-hidden="true">
            <Icon name="link" size={22} />
          </span>
          <p className="auth__kicker">跨平台远程控制</p>
          <h1 className="auth__headline">
            低延迟直连，
            <br />
            一切尽在掌握。
          </h1>
          <p className="auth__lede">
            端到端加密的点对点会话，自动 NAT 穿透，直连失败时无缝切换中继。所有状态来自真实接口。
          </p>
          <ul className="auth__features">
            <li>
              <Icon name="activity" size={16} /> 实时网络诊断与延迟采样
            </li>
            <li>
              <Icon name="shield" size={16} /> 设备指纹与按会话授权
            </li>
            <li>
              <Icon name="files" size={16} /> 会话内文件传输与剪贴板协作
            </li>
          </ul>
          <p className="auth__footnote">控制面：127.0.0.1:8787 · 协议 v1</p>
        </div>
      </section>

      <section className="auth__panel" aria-label="账号登录或注册">
        <Card className="auth__card">
          <div className="tabs" role="tablist" aria-label="登录或注册" onKeyDown={onTabKeyDown}>
            <button
              id="tab-login"
              role="tab"
              type="button"
              aria-selected={mode === "login"}
              aria-controls="panel-auth"
              tabIndex={mode === "login" ? 0 : -1}
              className={`tab${mode === "login" ? " is-active" : ""}`}
              onClick={() => switchMode("login")}
            >
              登录
            </button>
            <button
              id="tab-register"
              role="tab"
              type="button"
              aria-selected={mode === "register"}
              aria-controls="panel-auth"
              tabIndex={mode === "register" ? 0 : -1}
              className={`tab${mode === "register" ? " is-active" : ""}`}
              onClick={() => switchMode("register")}
            >
              注册
            </button>
          </div>

          <div
            id="panel-auth"
            role="tabpanel"
            aria-labelledby={mode === "login" ? "tab-login" : "tab-register"}
            className="auth__form-wrap"
          >
            <h2 className="auth__form-title">{mode === "login" ? "欢迎回来" : "创建账号"}</h2>
            <p className="auth__form-subtitle">
              {mode === "login" ? "使用邮箱与密码登录 EasyRemote 控制台。" : "注册后即可在任意设备上管理你的设备。"}
            </p>

            {offline ? (
              <InlineNote tone="warning">
                <span>控制面服务不可用，登录请求会失败。</span>
                <button type="button" className="link-button" onClick={() => void checkHealth()}>
                  重新检测
                </button>
              </InlineNote>
            ) : null}

            {formError ? (
              <div className="auth__error" role="alert">
                <Icon name="alert" size={18} />
                <div>
                  <p>{formError.userMessage}</p>
                  <p className="auth__error-meta">
                    {formError.displayCode}
                    {formError.requestId ? ` · 请求 ${formError.requestId}` : ""}
                  </p>
                </div>
              </div>
            ) : null}

            <form className="form" onSubmit={(event) => void onSubmit(event)} noValidate>
              {mode === "register" ? (
                <TextField
                  label="显示名称"
                  id="display-name"
                  autoComplete="nickname"
                  value={displayName}
                  onChange={(event) => setDisplayName(event.target.value)}
                  error={errors.displayName}
                  placeholder="例如 陈凯"
                  required
                />
              ) : null}

              <TextField
                label="邮箱"
                id="email"
                type="email"
                inputMode="email"
                autoComplete="email"
                value={email}
                onChange={(event) => setEmail(event.target.value)}
                error={errors.email}
                placeholder="you@example.com"
                required
              />

              <TextField
                label="密码"
                id="password"
                type="password"
                autoComplete={mode === "login" ? "current-password" : "new-password"}
                value={password}
                onChange={(event) => setPassword(event.target.value)}
                error={errors.password}
                hint={mode === "register" ? "至少 10 位，包含字母与数字" : undefined}
                required
              />

              {mode === "register" ? (
                <TextField
                  label="确认密码"
                  id="confirm-password"
                  type="password"
                  autoComplete="new-password"
                  value={confirm}
                  onChange={(event) => setConfirm(event.target.value)}
                  error={errors.confirm}
                  required
                />
              ) : null}

              {captcha ? (
                <div className="auth__captcha">
                  <TextField
                    label="图形验证码"
                    id="captcha"
                    inputMode="numeric"
                    autoComplete="off"
                    value={captchaCode}
                    onChange={(event) => setCaptchaCode(event.target.value)}
                    error={errors.captcha}
                    placeholder="输入右侧数字"
                    required
                  />
                  <button
                    type="button"
                    className="auth__captcha-image"
                    onClick={() => void refreshCaptcha()}
                    title="看不清？换一张"
                  >
                    <img
                      src={`data:image/png;base64,${captcha.png_base64}`}
                      alt="图形验证码"
                      width={150}
                      height={50}
                    />
                  </button>
                </div>
              ) : null}

              <Button type="submit" size="lg" loading={pending} className="auth__submit">
                {mode === "login" ? "登录" : "创建账号并登录"}
              </Button>
            </form>

            <p className="auth__legal">
              登录仅在当前标签页保留会话；关闭标签页后需要重新登录。
            </p>
          </div>
        </Card>
      </section>
    </div>
  );
}
