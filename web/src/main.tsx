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
import { Security } from "./features/Security";
import { City } from "./features/City";
import {
  banks,
  request,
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
  const [recover, reset] = useState(false);
  const [done, setDone] = useState(false);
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
      if (recover) {
        await request("recover", {
          email: email.value,
          code: new FormData(form).get("code"),
          password: password.value,
        });
        reset(false);
        setDone(true);
        toggle(false);
        password.value = "";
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
      <h1>{recover ? "Reset password" : "Welcome back"}</h1>
      <p>
        {recover
          ? "Use your single-use code. An enrolled passkey will still be required."
          : done
            ? "Password changed. Sign in again."
            : "Sign in with your Golden Hour account."}
      </p>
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
      {recover && (
        <>
          <label htmlFor="code">Recovery code</label>
          <input
            id="code"
            name="code"
            type="password"
            autoComplete="off"
            required
            minLength={64}
            maxLength={64}
          />
        </>
      )}
      <label htmlFor="password">{recover ? "New password" : "Password"}</label>
      <div className="pass">
        <input
          id="password"
          name="password"
          type={show ? "text" : "password"}
          placeholder="Enter password"
          autoComplete={recover ? "new-password" : "current-password"}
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
        {busy ? "Please wait…" : recover ? "Reset password" : "Sign in"}{" "}
        <ArrowRight size={18} />
      </button>
      <button
        type="button"
        disabled={busy}
        onClick={(e) => {
          e.currentTarget.form?.reset();
          toggle(false);
          report("");
          reset(!recover);
          setDone(false);
        }}
      >
        {recover ? "Back to sign in" : "Use recovery code"}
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
    let last = 0;
    function activity(event: Event) {
      if (!event.isTrusted || document.hidden || Date.now() - last < 15000)
        return;
      last = Date.now();
      void request("activity").catch(() => void refresh());
    }
    window.addEventListener("pointerdown", activity);
    window.addEventListener("keydown", activity);
    const timer = setInterval(() => {
      if (!document.hidden) void refresh();
    }, 15000);
    return () => {
      clearInterval(timer);
      window.removeEventListener("pointerdown", activity);
      window.removeEventListener("keydown", activity);
    };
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
      {!pending && <Security key={account.email} />}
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
