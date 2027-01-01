import { createRoot } from "react-dom/client";
import { useEffect, useRef, useState, type FormEvent } from "react";
import {
  ArrowRight,
  Eye,
  EyeOff,
  Clock3,
  LockKeyhole,
  LogOut,
} from "lucide-react";
import "@fontsource-variable/inter";
import "./style.css";
import { City } from "./features/City";
import { Dashboard } from "./features/Dashboard";
import {
  banks,
  currentAccount,
  signIn,
  signOut,
  signUp,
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
  const [mode, setMode] = useState<"login" | "signup">("login");
  const [show, toggle] = useState(false);
  const [error, report] = useState("");
  const [busy, setBusy] = useState(false);
  function switchMode(
    next: "login" | "signup",
    form: HTMLFormElement | null,
  ) {
    form?.reset();
    toggle(false);
    report("");
    setMode(next);
  }
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (busy) return;
    const form = event.currentTarget;
    const email = form.elements.namedItem("email") as HTMLInputElement;
    const password = form.elements.namedItem("password") as HTMLInputElement;
    setBusy(true);
    report("");
    try {
      if (mode === "signup") {
        const bank = String(new FormData(form).get("bank") ?? "");
        enter(await signUp(bank, email.value, password.value));
      } else enter(await signIn(email.value, password.value));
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
      <h1>
        {mode === "signup" ? "Request bank access" : "Welcome back"}
      </h1>
      <p>
        {mode === "signup"
          ? "Create a fraud officer account. An administrator must approve access before you can view cases."
          : "Sign in with your Golden Hour account."}
      </p>
      {mode === "signup" && (
        <>
          <label htmlFor="bank">Bank</label>
          <select id="bank" name="bank" required disabled={busy} defaultValue="">
            <option value="" disabled>
              Select your bank
            </option>
            {Object.entries(banks).map(([code, name]) => (
              <option key={code} value={code}>
                {name}
              </option>
            ))}
          </select>
        </>
      )}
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
          autoComplete={mode === "login" ? "current-password" : "new-password"}
          required
          minLength={mode === "login" ? undefined : 12}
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
      {mode === "signup" && (
        <p className="hint">
          Use 12–128 characters and avoid common passwords.
        </p>
      )}
      {error && (
        <div className="problem" role="alert">
          {error}
        </div>
      )}
      <button disabled={busy} className="primary" type="submit">
        {busy
          ? "Please wait…"
          : mode === "signup"
            ? "Create account"
            : "Sign in"}{" "}
        <ArrowRight size={18} />
      </button>
      <div className="links">
        {mode === "login" ? (
          <button
            type="button"
            disabled={busy}
            onClick={(e) => switchMode("signup", e.currentTarget.form)}
          >
            Request bank access
          </button>
        ) : (
          <button
            type="button"
            disabled={busy}
            onClick={(e) => switchMode("login", e.currentTarget.form)}
          >
            Back to sign in
          </button>
        )}
      </div>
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
    if (!user && location.hash)
      history.replaceState(null, "", location.pathname + location.search);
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
    if (account === undefined) {
      document.title = "Golden Hour";
    } else if (account === null) {
      document.title = "Sign in | Golden Hour";
    } else if (account.status === "pending") {
      document.title = "Approval pending | Golden Hour";
    }
  }, [account]);

  useEffect(() => {
    if (!account || leaving) return;
    const timer = setInterval(() => {
      if (!document.hidden) void refresh();
    }, 15000);
    return () => clearInterval(timer);
  }, [account?.email, leaving]);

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
    return error ? (
      <main className="access">
        <City />
        <section className="formwrap">
          <div className="entry">
            <p role="alert">{error}</p>
            <button className="secondary" onClick={() => void refresh()}>
              Retry
            </button>
          </div>
        </section>
      </main>
    ) : (
      <div className="boot-blank" role="status" aria-label="Checking your session" />
    );
  if (account === null)
    return (
      <main className="access">
        <City />
        <section className="formwrap">
          <Login enter={changeSession} />
        </section>
      </main>
    );
  if (account.status === "pending")
    return (
      <main className="access">
        <City />
        <section className="formwrap">
          <div className="entry">
            <Clock3 size={36} />
            <h1>Approval pending</h1>
            <p>{account.email}</p>
            <strong>{"Fraud officer · " + banks[account.bank]}</strong>
            <p>Your bank access is awaiting approval.</p>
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
        </section>
      </main>
    );
  return (
    <Dashboard
      account={account}
      onLogout={logout}
      leaving={leaving}
      logoutError={error}
    />
  );
}
createRoot(document.getElementById("root")!).render(<Session />);
