import { useEffect, useState } from "react";
import {
  Check,
  Clock3,
  Copy,
  Fingerprint,
  KeyRound,
  LogOut,
  Monitor,
  ShieldAlert,
  ShieldCheck,
} from "lucide-react";
import { passkey, request } from "../lib/session";

type Info = {
  enrolled: boolean;
  warning: boolean;
  sessions: { current: boolean; browser: string; last: string }[];
  events:
    | { event: string; browser: string | null; happened_at: string }[]
    | null;
};

function eventTone(event: string) {
  if (event.startsWith("Failed") || event === "Access suspended") return "red";
  if (
    event === "Signed in" ||
    event === "Passkey enabled" ||
    event === "Access approved"
  )
    return "green";
  return "purple";
}

export function Security({ embedded = false }: { embedded?: boolean }) {
  const [info, setInfo] = useState<Info>();
  const [error, report] = useState("");
  const [busy, setBusy] = useState(false);
  const [code, setCode] = useState("");
  const [copied, setCopied] = useState(false);

  async function refresh() {
    const result = await request("security");
    setInfo(await result!.json());
  }

  useEffect(() => {
    function check() {
      if (!document.hidden) void refresh().catch(() => setInfo(undefined));
    }
    check();
    const timer = setInterval(check, 30000);
    return () => clearInterval(timer);
  }, []);

  async function run(action: "passkey" | "revoke" | "recovery-code") {
    setBusy(true);
    report("");
    setCopied(false);
    try {
      if (action === "passkey") await passkey();
      else {
        const result = await request(action);
        if (action === "recovery-code") setCode((await result!.json()).code);
      }
      await refresh();
    } catch (e) {
      report(
        e instanceof Error && e.constructor === Error
          ? e.message
          : "Could not confirm the action. Please try again.",
      );
    } finally {
      setBusy(false);
    }
  }

  async function copyCode() {
    if (!code) return;
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
      setTimeout(() => setCopied(false), 2000);
    } catch {
      report("Could not copy automatically. Select the code and copy it.");
    }
  }

  const content = !info ? (
    <div className="card">
      <p className="muted">Loading security details…</p>
    </div>
  ) : (
    <div className="sec-layout">
      {/* Compact security posture strip */}
      <div className="sec-stats">
        <div className="card tr-kpi featured">
          <span className="kpi-label">Two-step sign-in (MFA)</span>
          <strong className="sec-stat-val">
            {info.enrolled ? "Passkey Active" : "Password Only"}
          </strong>
          <div className="tr-meta">
            <span>WebAuthn 2nd factor</span>
            <span className={`pill ${info.enrolled ? "green" : "amber"}`}>
              {info.enrolled ? "Protected" : "Not enrolled"}
            </span>
          </div>
        </div>
        <div className="card tr-kpi">
          <span className="kpi-label">Active Sessions</span>
          <strong className="sec-stat-val">{info.sessions.length}</strong>
          <div className="tr-meta">
            <span>15-min inactivity timeout</span>
            <span>8-hr max</span>
          </div>
        </div>
        <div className="card tr-kpi">
          <span className="kpi-label">Sensitive Action Guard</span>
          <strong className="sec-stat-val">5 min</strong>
          <div className="tr-meta">
            <span>Fresh sign-in required</span>
            <span className="pill purple">Enforced</span>
          </div>
        </div>
      </div>

      {/* 2x2 Security cards */}
      <div className="sec-grid">
        <div className="card sec-card">
          <div className="card-head">
            <h2 className="card-title sec-title">
              <Fingerprint size={16} /> Two-step sign-in
            </h2>
            <span className={`pill ${info.enrolled ? "green" : "amber"}`}>
              {info.enrolled ? "Enabled" : "Optional"}
            </span>
          </div>
          {info.enrolled ? (
            <div className="sec-ok-box">
              <ShieldCheck size={18} className="txt-green" />
              <div>
                <strong>Password and passkey required.</strong>
                <p className="muted">
                  Every new sign-in verifies your password first, then requires
                  your enrolled WebAuthn passkey.
                </p>
              </div>
            </div>
          ) : location.hostname === "127.0.0.1" ? (
            <p className="muted">
              WebAuthn requires a domain name. Open{" "}
              <a
                className="link-accent"
                href={
                  location.origin.replace("127.0.0.1", "localhost") + "/login"
                }
              >
                localhost
              </a>{" "}
              to enroll and sign in with a passkey.
            </p>
          ) : (
            <>
              <p className="muted">
                Future sign-ins will require this passkey and your password.
                Enrolling immediately ends all other active sessions. A recovery
                code only resets your password.
              </p>
              <div className="sec-actions">
                <button
                  type="button"
                  className="btn-purple"
                  disabled={busy}
                  onClick={() => void run("passkey")}
                >
                  <Fingerprint size={15} /> Enable passkey
                </button>
              </div>
            </>
          )}
        </div>

        <div className="card sec-card">
          <div className="card-head">
            <h2 className="card-title sec-title">
              <KeyRound size={16} /> Password recovery
            </h2>
            <span className="pill purple">Single-use</span>
          </div>
          {code ? (
            <>
              <p className="muted">
                Save this 64-character one-time code offline now. It will not be
                shown again once hidden.
              </p>
              <code className="sec-code">{code}</code>
              <div className="sec-actions">
                <button
                  type="button"
                  className="btn-purple"
                  onClick={() => void copyCode()}
                >
                  {copied ? <Check size={14} /> : <Copy size={14} />}
                  {copied ? "Copied" : "Copy code"}
                </button>
                <button
                  type="button"
                  className="btn-outline"
                  onClick={() => {
                    setCode("");
                    setCopied(false);
                  }}
                >
                  Hide code
                </button>
              </div>
            </>
          ) : (
            <>
              <p className="muted">
                Generate a single-use recovery code to reset your password if
                locked out. Generating a new code invalidates any previous one
                and keeps any enrolled passkey intact.
              </p>
              <div className="sec-actions">
                <button
                  type="button"
                  className="btn-outline"
                  disabled={busy}
                  onClick={() => void run("recovery-code")}
                >
                  <KeyRound size={14} /> Generate code and invalidate previous
                  code
                </button>
              </div>
            </>
          )}
        </div>

        <div className="card sec-card">
          <div className="card-head">
            <h2 className="card-title sec-title">
              <Monitor size={16} /> Active sessions ({info.sessions.length})
            </h2>
            {info.sessions.length > 1 && (
              <button
                type="button"
                className="btn-red"
                disabled={busy}
                onClick={() => void run("revoke")}
              >
                <LogOut size={13} /> End other sessions
              </button>
            )}
          </div>
          <p className="muted sec-sub">
            Sessions expire automatically after 15 minutes of inactivity.
            Background polling does not extend your session.
          </p>
          <div className="list-stack">
            {info.sessions.map((s, i) => (
              <div key={i} className="sec-row">
                <div className="sec-row-left">
                  <Monitor size={15} className="muted" />
                  <div>
                    <strong>
                      {s.browser}{" "}
                      {s.current && <span className="pill green">Current</span>}
                    </strong>
                    <small>
                      Last active: {new Date(s.last).toLocaleString()}
                    </small>
                  </div>
                </div>
              </div>
            ))}
          </div>
        </div>

        <div className="card sec-card">
          <div className="card-head">
            <h2 className="card-title sec-title">
              <Clock3 size={16} /> Recent authentication activity
            </h2>
            <span className="muted">Last 10 events</span>
          </div>
          {!info.events || info.events.length === 0 ? (
            <p className="muted">No authentication events recorded yet.</p>
          ) : (
            <div className="list-stack">
              {info.events.map((e, i) => (
                <div key={i} className="sec-row">
                  <div className="sec-row-left">
                    <span className={`pill ${eventTone(e.event)}`}>
                      {e.event}
                    </span>
                    {e.browser && (
                      <span className="sec-browser">{e.browser}</span>
                    )}
                  </div>
                  <small className="sec-time">
                    {new Date(e.happened_at).toLocaleString()}
                  </small>
                </div>
              ))}
            </div>
          )}
        </div>
      </div>
    </div>
  );

  return (
    <div className="security">
      {info?.warning && (
        <div className="problem sec-alert" role="alert">
          <ShieldAlert size={16} />
          <span>
            Multiple failed sign-ins in the last 15 minutes. Review your active
            sessions and recent activity below.
          </span>
        </div>
      )}
      {error && (
        <div className="problem sec-alert" role="alert">
          <ShieldAlert size={16} />
          <span>{error}</span>
        </div>
      )}
      {embedded ? (
        content
      ) : (
        <details
          onToggle={(e) => {
            if (!e.currentTarget.open) setCode("");
          }}
        >
          <summary>Account security</summary>
          {content}
        </details>
      )}
    </div>
  );
}
