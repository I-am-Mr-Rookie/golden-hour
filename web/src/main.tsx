import { createRoot } from "react-dom/client";
import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  ArrowRight,
  Eye,
  EyeOff,
  ShieldCheck,
  Clock3,
  LockKeyhole,
  LogOut,
} from "lucide-react";
import "@fontsource-variable/inter";
import "./style.css";
import { City } from "./features/City";
import {
  banks,
  currentAccount,
  signIn,
  signOut,
  type Account,
} from "./lib/session";

const changes =
  typeof BroadcastChannel === "undefined"
    ? null
    : new BroadcastChannel("golden-hour-auth");
function message(error: unknown) {
  return error instanceof Error && error.constructor === Error
    ? error.message
    : "Connection interrupted. Check your connection and retry.";
}

function Login({ enter }: { enter: (account: Account) => void }) {
  const [show, toggle] = useState(false);
  const [error, report] = useState("");
  const [busy, setBusy] = useState(false);
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    const form = event.currentTarget;
    const email = form.elements.namedItem("email") as HTMLInputElement;
    const password = form.elements.namedItem("password") as HTMLInputElement;
    setBusy(true);
    report("");
    try {
      enter(await signIn(email.value, password.value));
    } catch (e) {
      report(message(e));
      password.value = "";
      toggle(false);
    } finally {
      setBusy(false);
    }
  }
  return (
    <form className="entry" method="post" onSubmit={submit} aria-busy={busy}>
      <small>SECURE PORTAL</small>
      <h1>Welcome back</h1>
      <p>Sign in with your Golden Hour account.</p>
      <label htmlFor="email">Work email</label>
      <input
        id="email"
        name="email"
        type="email"
        autoComplete="username"
        autoCapitalize="none"
        spellCheck={false}
        placeholder="you@bank.com"
        required
        maxLength={254}
        readOnly={busy}
      />
      <label htmlFor="password">Password</label>
      <div className="pass">
        <input
          id="password"
          name="password"
          type={show ? "text" : "password"}
          placeholder="Enter password"
          autoComplete="current-password"
          required
          maxLength={128}
          readOnly={busy}
        />
        <button
          type="button"
          disabled={busy}
          aria-label={show ? "Hide password" : "Show password"}
          onClick={() => toggle(!show)}
        >
          {show ? <EyeOff /> : <Eye />}
        </button>
      </div>
      {error && (
        <div className="problem" role="alert">
          {error}
        </div>
      )}
      <button disabled={busy} className="primary" type="submit">
        {busy ? "Signing in…" : "Sign in"} <ArrowRight size={18} />
      </button>
      <footer>
        <LockKeyhole size={14} /> Authorized personnel only
      </footer>
    </form>
  );
}

function Session() {
  const [account, setAccount] = useState<Account | null>();
  const [error, report] = useState("");
  const [leaving, setLeaving] = useState(false);
  const activeCheck = useRef<AbortController | null>(null);
  function changeSession(user: Account | null) {
    activeCheck.current?.abort();
    setAccount(user);
    report("");
    changes?.postMessage("refresh");
  }

  async function refresh() {
    activeCheck.current?.abort();
    const check = new AbortController();
    activeCheck.current = check;
    try {
      const user = await currentAccount(check.signal);
      if (!check.signal.aborted) {
        setAccount(user);
        report("");
      }
    } catch (e) {
      if (!check.signal.aborted) {
        setAccount(undefined);
        report(message(e));
      }
    }
  }
  useEffect(() => {
    void refresh();
    function changed() {
      setAccount(undefined);
      void refresh();
    }
    function visible() {
      if (!document.hidden) void refresh();
    }
    function restore(event: PageTransitionEvent) {
      if (event.persisted) changed();
    }
    changes?.addEventListener("message", changed);
    window.addEventListener("pageshow", restore);
    document.addEventListener("visibilitychange", visible);
    return () => {
      activeCheck.current?.abort();
      changes?.removeEventListener("message", changed);
      window.removeEventListener("pageshow", restore);
      document.removeEventListener("visibilitychange", visible);
    };
  }, []);
  useEffect(() => {
    if (!account || leaving) return;
    const timer = setInterval(() => {
      if (!document.hidden) void refresh();
    }, 15000);
    return () => clearInterval(timer);
  }, [account, leaving]);

  async function logout() {
    setLeaving(true);
    activeCheck.current?.abort();
    try {
      await signOut();
      changeSession(null);
    } catch {
      report("Sign-out was not confirmed. Please try again.");
    } finally {
      setLeaving(false);
    }
  }

  if (account === undefined)
    return (
      <div className="entry">
        {error ? (
          <>
            <p role="alert">{error}</p>
            <button className="secondary" onClick={() => void refresh()}>
              Retry
            </button>
          </>
        ) : (
          <p role="status">Checking your session…</p>
        )}
      </div>
    );
  if (account === null) return <Login enter={changeSession} />;
  const pending = account.status === "pending";
  return (
    <div className="entry">
      {pending ? <Clock3 size={36} /> : <ShieldCheck size={40} />}
      <h1>{pending ? "Approval pending" : "Signed in"}</h1>
      <p>{account.email}</p>
      <strong>
        {account.role === "admin"
          ? "Super admin"
          : "Fraud officer · " + banks[account.bank]}
      </strong>
      {pending && <p>Your bank access is awaiting approval.</p>}
      {error && (
        <div className="problem" role="alert">
          {error}
        </div>
      )}
      <button className="primary" disabled={leaving} onClick={logout}>
        <LogOut size={17} />
        {leaving ? "Signing out…" : "Sign out"}
      </button>
    </div>
  );
}
createRoot(document.getElementById("root")!).render(
  <main className="access">
    <City />
    <section className="formwrap">
      <Session />
    </section>
  </main>,
);
