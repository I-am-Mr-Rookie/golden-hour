import { useEffect, useState } from "react";
import { passkey, request } from "../lib/session";

type Info = {
  enrolled: boolean;
  warning: boolean;
  sessions: { current: boolean; browser: string; last: string }[];
  events:
    { event: string; browser: string | null; happened_at: string }[] | null;
};

export function Security() {
  const [info, setInfo] = useState<Info>();
  const [error, report] = useState("");
  const [busy, setBusy] = useState(false);
  const [code, setCode] = useState("");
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
  return (
    <>
      {info?.warning && (
        <p className="problem" role="alert">
          Multiple failed sign-ins in the last 15 minutes. Review your sessions.
        </p>
      )}
      <details
        className="security"
        onToggle={(e) => {
          if (!e.currentTarget.open) setCode("");
        }}
      >
        <summary>Account security</summary>
        {!info ? (
          <p>Security details unavailable.</p>
        ) : (
          <>
            <h3>Two-step sign-in</h3>
            {info.enrolled ? (
              <p>Password and passkey required.</p>
            ) : location.hostname === "127.0.0.1" ? (
              <p>
                Use{" "}
                <a
                  href={
                    location.origin.replace("127.0.0.1", "localhost") + "/login"
                  }
                >
                  localhost
                </a>{" "}
                for passkey sign-in and setup.
              </p>
            ) : (
              <>
                <p>
                  Future sign-ins will require this passkey and your password.
                  Other sessions will end. A recovery code only resets your
                  password.
                </p>
                <button disabled={busy} onClick={() => run("passkey")}>
                  Enable passkey
                </button>
              </>
            )}
            <h3>Password recovery</h3>
            {code ? (
              <>
                <p>Save this one-time code offline before closing.</p>
                <code>{code}</code>
                <button onClick={() => setCode("")}>Hide code</button>
              </>
            ) : (
              <button disabled={busy} onClick={() => run("recovery-code")}>
                Generate code and invalidate previous code
              </button>
            )}
            <h3>Active sessions</h3>
            {info.sessions.map((s, i) => (
              <div key={i}>
                {s.browser}
                {s.current ? " (current)" : ""} ·{" "}
                {new Date(s.last).toLocaleString()}
              </div>
            ))}
            {info.sessions.length > 1 && (
              <button disabled={busy} onClick={() => run("revoke")}>
                End other sessions
              </button>
            )}
            <h3>Recent activity</h3>
            {info.events?.map((e, i) => (
              <div key={i}>
                {e.event} {e.browser} ·{" "}
                {new Date(e.happened_at).toLocaleString()}
              </div>
            ))}
          </>
        )}
        {error && <p role="alert">{error}</p>}
      </details>
    </>
  );
}
