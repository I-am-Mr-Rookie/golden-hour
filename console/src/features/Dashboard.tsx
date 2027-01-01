import { useEffect, useState, type FormEvent } from "react";
import {
  AlertTriangle,
  Bell,
  Building2,
  CheckCircle2,
  FileText,
  FolderKanban,
  LayoutDashboard,
  LogOut,
  Menu,
  Pencil,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
import { banks, type Account } from "../lib/session";
import {
  cityTime,
  createNotice,
  deleteNotice,
  formatMoney,
  formatUsd,
  getAiStatus,
  getBanks,
  getCase,
  getCases,
  getDocuments,
  getEventFailures,
  getNotices,
  label,
  setBankStatus,
  updateNotice,
  type AiStatus,
  type BankAccount,
  type CaseRecord,
  type CasesResponse,
  type EventFailure,
  type PortalDocument,
  type PortalNotice,
} from "../lib/api";
import { AreaChart, Donut } from "./Charts";
import { CaseDetail } from "./CaseDetail";

type Tab =
  | "dashboard"
  | "cases"
  | "banks"
  | "failures"
  | "notices"
  | "documents";

const ADMIN_TABS: Tab[] = [
  "dashboard",
  "cases",
  "banks",
  "failures",
  "documents",
];
const OFFICER_TABS: Tab[] = [
  "dashboard",
  "cases",
  "notices",
  "documents",
];

const TAB_TITLES: Record<Tab, string> = {
  dashboard: "Dashboard",
  cases: "Cases",
  banks: "Bank Access",
  failures: "Failures",
  notices: "Notices",
  documents: "Documents",
};

function readHash(isAdmin: boolean): { tab: Tab; caseId: string | null } {
  const allowed = isAdmin ? ADMIN_TABS : OFFICER_TABS;
  const raw = location.hash.replace(/^#\/?/, "");
  const [head, ...rest] = raw.split("/");
  if (head === "cases" && rest.length > 0) {
    try {
      return { tab: "cases", caseId: decodeURIComponent(rest.join("/")) };
    } catch {
      return { tab: "cases", caseId: null };
    }
  }
  const tab = allowed.includes(head as Tab) ? (head as Tab) : "dashboard";
  return { tab, caseId: null };
}

function writeHash(tab: Tab, caseId: string | null = null) {
  const next =
    tab === "cases" && caseId
      ? `#cases/${encodeURIComponent(caseId)}`
      : tab === "dashboard"
        ? "#dashboard"
        : `#${tab}`;
  if (location.hash !== next) history.replaceState(null, "", next);
}

export function Dashboard({
  account,
  onLogout,
  leaving,
  logoutError,
}: {
  account: Account;
  onLogout: () => void;
  leaving: boolean;
  logoutError: string;
}) {
  const isAdmin = account.role === "admin";
  const initial = readHash(isAdmin);
  const [tab, setTab] = useState<Tab>(initial.tab);
  const [navOpen, setNavOpen] = useState(false);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");
  const [data, setData] = useState<CasesResponse>({
    cases: [],
    total_cost_usd: 0,
    failures: [],
  });
  const [bankList, setBankList] = useState<BankAccount[]>([]);
  const [eventFailures, setEventFailures] = useState<EventFailure[]>([]);
  const [aiStatus, setAiStatus] = useState<AiStatus | null>(null);
  const [notices, setNotices] = useState<PortalNotice[]>([]);
  const [documents, setDocuments] = useState<PortalDocument[]>([]);
  const [selectedCase, setSelectedCase] = useState<CaseRecord | null>(null);
  const [activeCaseId, setActiveCaseId] = useState<string | null>(initial.caseId);
  const [statusFilter, setStatusFilter] = useState("ALL");
  const [caseQuery, setCaseQuery] = useState("");
  const [docQuery, setDocQuery] = useState("");
  const [busyId, setBusyId] = useState<number | null>(null);

  // Notice form state (officer only)
  const [editingNotice, setEditingNotice] = useState<number | null>(null);
  const [noticeTitle, setNoticeTitle] = useState("");
  const [noticeBody, setNoticeBody] = useState("");
  const [noticeBusy, setNoticeBusy] = useState(false);

  async function loadAll(silent = false) {
    if (!silent) setLoading(true);
    setError("");
    try {
      const [casesRes, docsRes] = await Promise.all([
        getCases(),
        getDocuments(),
      ]);
      setData(casesRes);
      setDocuments(docsRes.documents);
      if (isAdmin) {
        const [banksRes, failRes, status] = await Promise.all([
          getBanks(),
          getEventFailures(),
          getAiStatus().catch(() => null),
        ]);
        setBankList(banksRes.banks);
        setEventFailures(failRes.failures);
        setAiStatus(status);
      } else {
        const noticesRes = await getNotices();
        setNotices(noticesRes.notices);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not load portal data.");
    } finally {
      if (!silent) setLoading(false);
    }
  }

  useEffect(() => {
    void loadAll();
    const timer = setInterval(() => {
      if (!document.hidden) void loadAll(true);
    }, 10000);
    return () => clearInterval(timer);
  }, [account.email, account.role]);

  useEffect(() => {
    function onHash() {
      const next = readHash(isAdmin);
      setTab(next.tab);
      setActiveCaseId(next.caseId);
      if (!next.caseId) setSelectedCase(null);
    }
    window.addEventListener("hashchange", onHash);
    return () => window.removeEventListener("hashchange", onHash);
  }, [isAdmin]);

  useEffect(() => {
    const pageName =
      tab === "cases" && (selectedCase?.id || activeCaseId)
        ? `Case ${selectedCase?.id || activeCaseId}`
        : TAB_TITLES[tab];
    document.title = `${pageName} | Golden Hour`;
  }, [tab, selectedCase?.id, activeCaseId]);

  useEffect(() => {
    if (!activeCaseId) return;
    let cancelled = false;
    void getCase(activeCaseId)
      .then((detail) => {
        if (!cancelled) setSelectedCase(detail);
      })
      .catch(() => {
        if (!cancelled) {
          setSelectedCase(null);
          setActiveCaseId(null);
          writeHash("cases");
        }
      });
    return () => {
      cancelled = true;
    };
  }, [activeCaseId, account.email]);

  async function openCase(id: string) {
    setError("");
    try {
      const detail = await getCase(id);
      setSelectedCase(detail);
      setActiveCaseId(id);
      setTab("cases");
      writeHash("cases", id);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not open case.");
    }
  }

  async function toggleBank(b: BankAccount, next: "approved" | "suspended") {
    setBusyId(b.id);
    setError("");
    try {
      await setBankStatus(b.id, next);
      await loadAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not update bank status.");
    } finally {
      setBusyId(null);
    }
  }

  async function saveNotice(e: FormEvent) {
    e.preventDefault();
    if (!noticeTitle.trim() || !noticeBody.trim() || noticeBusy) return;
    setNoticeBusy(true);
    setError("");
    try {
      if (editingNotice !== null) {
        await updateNotice(editingNotice, noticeTitle.trim(), noticeBody.trim());
      } else {
        await createNotice(noticeTitle.trim(), noticeBody.trim());
      }
      setEditingNotice(null);
      setNoticeTitle("");
      setNoticeBody("");
      const res = await getNotices();
      setNotices(res.notices);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not save notice.");
    } finally {
      setNoticeBusy(false);
    }
  }

  async function removeNotice(id: number) {
    setBusyId(id);
    setError("");
    try {
      await deleteNotice(id);
      const res = await getNotices();
      setNotices(res.notices);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not delete notice.");
    } finally {
      setBusyId(null);
    }
  }

  function go(next: Tab) {
    setTab(next);
    setSelectedCase(null);
    setActiveCaseId(null);
    writeHash(next);
    setNavOpen(false);
  }

  const totalStolen = data.cases.reduce(
    (s, c) => s + (typeof c.stolen === "number" && Number.isFinite(c.stolen) ? c.stolen : 0),
    0,
  );
  const totalFrozen = data.cases.reduce(
    (s, c) => s + (typeof c.frozen === "number" && Number.isFinite(c.frozen) ? c.frozen : 0),
    0,
  );
  const totalFreezes = data.cases.reduce((s, c) => s + (c.freezes?.length ?? 0), 0);
  const urgentCount = data.cases.filter((c) => c.urgent).length;
  const frozenPct = totalStolen > 0 ? (totalFrozen / totalStolen) * 100 : 0;

  const openCount = data.cases.filter((c) => (c.status ?? "OPEN") === "OPEN").length;
  const fullyFrozenCount = data.cases.filter((c) => c.outcome === "RECOVERED").length;
  const partialCount = data.cases.filter((c) => c.outcome === "PARTIAL").length;
  const otherCount = Math.max(0, data.cases.length - openCount - fullyFrozenCount - partialCount);
  const recentCases = [...data.cases]
    .sort((a, b) => {
      const aOpenUrgent =
        (a.status ?? "OPEN") === "OPEN" && Boolean(a.urgent) ? 1 : 0;
      const bOpenUrgent =
        (b.status ?? "OPEN") === "OPEN" && Boolean(b.urgent) ? 1 : 0;
      if (aOpenUrgent !== bOpenUrgent) return bOpenUrgent - aOpenUrgent;
      const aStolen =
        typeof a.stolen === "number" && Number.isFinite(a.stolen) ? a.stolen : 0;
      const bStolen =
        typeof b.stolen === "number" && Number.isFinite(b.stolen) ? b.stolen : 0;
      if (aStolen !== bStolen) return bStolen - aStolen;
      const aFrozen =
        typeof a.frozen === "number" && Number.isFinite(a.frozen) ? a.frozen : 0;
      const bFrozen =
        typeof b.frozen === "number" && Number.isFinite(b.frozen) ? b.frozen : 0;
      return bFrozen - aFrozen;
    })
    .slice(0, 6);

  const caseNeedle = caseQuery.trim().toLowerCase();
  const visibleCases = data.cases.filter((c) => {
    const statusOk =
      statusFilter === "ALL" ||
      (c.status ?? "OPEN") === statusFilter ||
      (statusFilter === "URGENT" && Boolean(c.urgent)) ||
      (statusFilter === "UNSURE" && Boolean(c.unsure));
    if (!statusOk) return false;
    if (!caseNeedle) return true;
    const hay = [
      c.id,
      c.status ?? "",
      c.outcome ?? "",
      ...c.banks,
      ...c.banks.map((b) => banks[b] ?? ""),
    ]
      .join(" ")
      .toLowerCase();
    return hay.includes(caseNeedle);
  });

  const docNeedle = docQuery.trim().toLowerCase();
  const visibleDocs = docNeedle
    ? documents.filter((d) =>
        [d.id, d.issuer, banks[d.issuer] ?? "", d.title, d.body ?? ""]
          .join(" ")
          .toLowerCase()
          .includes(docNeedle),
      )
    : documents;

  const roleLabel = isAdmin
    ? "Super admin"
    : "Fraud officer · " + banks[account.bank];

  const initials = account.email.slice(0, 2).toUpperCase();
  const totalFailures = data.failures.length + eventFailures.length;

  return (
    <div className="shell">
      <aside className={`sidebar ${navOpen ? "open" : ""}`}>
        <div className="side-brand">
          <span className="side-logo">
            <ShieldCheck size={22} />
          </span>
          <span>Golden Hour</span>
          <button
            type="button"
            className="side-close"
            aria-label="Close navigation"
            onClick={() => setNavOpen(false)}
          >
            <X size={18} />
          </button>
        </div>

        <nav className="side-nav" aria-label="Portal navigation">
          <div className="nav-group">MAIN</div>
          <button
            type="button"
            className={tab === "dashboard" ? "active" : ""}
            onClick={() => go("dashboard")}
          >
            <LayoutDashboard size={17} />
            <span>Dashboard</span>
            <em className="nav-badge">{data.cases.length}</em>
          </button>
          <button
            type="button"
            className={tab === "cases" ? "active" : ""}
            onClick={() => go("cases")}
          >
            <FolderKanban size={17} />
            <span>Cases</span>
            {urgentCount > 0 && <em className="nav-badge hot">{urgentCount}</em>}
          </button>

          <div className="nav-group">OPERATIONS</div>
          {isAdmin ? (
            <>
              <button
                type="button"
                className={tab === "banks" ? "active" : ""}
                onClick={() => go("banks")}
              >
                <Building2 size={17} />
                <span>Bank Access</span>
                <em className="nav-badge">{bankList.length}</em>
              </button>
              <button
                type="button"
                className={tab === "failures" ? "active" : ""}
                onClick={() => go("failures")}
              >
                <AlertTriangle size={17} />
                <span>Failures</span>
                {totalFailures > 0 && (
                  <em className="nav-badge hot">{totalFailures}</em>
                )}
              </button>
            </>
          ) : (
            <button
              type="button"
              className={tab === "notices" ? "active" : ""}
              onClick={() => go("notices")}
            >
              <Bell size={17} />
              <span>Notices</span>
              <em className="nav-badge">{notices.length}</em>
            </button>
          )}
          <button
            type="button"
            className={tab === "documents" ? "active" : ""}
            onClick={() => go("documents")}
          >
            <FileText size={17} />
            <span>Documents</span>
          </button>

        </nav>

        <div className="side-foot">
          <div className="side-user">
            <span className="avatar">{initials}</span>
            <div className="user-meta">
              <strong>{account.email}</strong>
              <small>{isAdmin ? "Company Admin" : banks[account.bank]}</small>
            </div>
          </div>
        </div>
      </aside>

      <div className="workspace">
        <header className="topbar">
          <div className="top-left">
            <button
              type="button"
              className="menu-btn"
              aria-label="Toggle navigation"
              onClick={() => setNavOpen(!navOpen)}
            >
              <Menu size={20} />
            </button>
            <span className="role-pill">{roleLabel}</span>
          </div>
          <div className="top-right">
            <button
              type="button"
              className="icon-btn"
              aria-label="Refresh data"
              onClick={() => void loadAll()}
              disabled={loading}
            >
              <RefreshCw size={16} className={loading ? "spin" : ""} />
            </button>
            <button
              type="button"
              className="signout-btn"
              disabled={leaving}
              onClick={onLogout}
            >
              <LogOut size={16} />
              <span>{leaving ? "Signing out…" : "Sign out"}</span>
            </button>
          </div>
        </header>

        <main className="content">
          {(error || logoutError) && (
            <div className="problem" role="alert">
              {error || logoutError}
            </div>
          )}

          {tab === "dashboard" && (
            <>
              <div className="page-head">
                <div>
                  <h1 className="page-title">
                    Welcome back, {isAdmin ? "Admin" : banks[account.bank]}!
                  </h1>
                  <p className="page-sub">
                    {isAdmin
                      ? "Cross-bank fraud response, failures, bank approvals, and LLM spend."
                      : "Active fraud cases, freezes, money routes, and notices for your bank."}
                  </p>
                </div>
                <div className="head-actions">
                  <button
                    type="button"
                    className="btn-outline"
                    onClick={() => void loadAll()}
                    disabled={loading}
                  >
                    <RefreshCw size={14} className={loading ? "spin" : ""} /> Refresh
                  </button>
                  <button
                    type="button"
                    className="btn-purple"
                    onClick={() => go("cases")}
                  >
                    Inspect cases
                  </button>
                </div>
              </div>

              {/* Top 4 minimalist banking KPI cards */}
              <div className="tr-kpis">
                <div className="card tr-kpi featured">
                  <span className="kpi-label">Total Frozen</span>
                  <strong className="tr-num">{formatMoney(totalFrozen)}</strong>
                  <div className="tr-meta">
                    <span>{Math.round(frozenPct)}% of stolen</span>
                    <span>{totalFreezes} freezes</span>
                  </div>
                </div>
                <div className="card tr-kpi">
                  <span className="kpi-label">Reported Stolen</span>
                  <strong className="tr-num">{formatMoney(totalStolen)}</strong>
                  <div className="tr-meta">
                    <span>{data.cases.length} cases</span>
                    <span>{openCount} open</span>
                  </div>
                </div>
                <div className="card tr-kpi">
                  <span className="kpi-label">
                    {isAdmin ? "Approved Banks" : "Active Notices"}
                  </span>
                  <strong className="tr-num">
                    {isAdmin
                      ? bankList.filter((b) => b.status === "approved").length
                      : notices.length}
                  </strong>
                  <div className="tr-meta">
                    <span>
                      {isAdmin
                        ? `${bankList.filter((b) => b.status === "pending").length} pending`
                        : `${documents.length} docs`}
                    </span>
                    <button
                      type="button"
                      className="link-accent"
                      onClick={() => go(isAdmin ? "banks" : "notices")}
                    >
                      Manage
                    </button>
                  </div>
                </div>
                <div className="card tr-kpi">
                  <span className="kpi-label">Estimated LLM Cost</span>
                  <strong className="tr-num">
                    {formatUsd(data.total_cost_usd)}
                  </strong>
                  <div className="tr-meta">
                    <span>{isAdmin ? "All banks" : banks[account.bank]}</span>
                    <span>{isAdmin ? `${totalFailures} failures` : `${urgentCount} urgent`}</span>
                  </div>
                  {isAdmin && !loading && (
                    <p className="muted" title={aiStatus?.reason}>
                      {aiStatus === null
                        ? "AI status unavailable"
                        : aiStatus.enabled
                          ? "AI online"
                          : "AI degraded"}
                    </p>
                  )}
                </div>
              </div>

              {/* Middle 2-column chart row: Area chart + Donut */}
              <div className="tr-mid">
                <div className="card">
                  <div className="card-head">
                    <div>
                      <h2 className="card-title">Frozen Amount Overview</h2>
                      <strong className="tr-big">{formatMoney(totalFrozen)}</strong>
                    </div>
                    <div className="tr-deltas">
                      <span className="delta-down">
                        Stolen {formatMoney(totalStolen)}
                      </span>
                      <span className="delta-up">
                        Frozen {Math.round(frozenPct)}%
                      </span>
                    </div>
                  </div>
                  <AreaChart
                    values={recentCases.map((c) => c.frozen)}
                    labels={recentCases.map((c) => c.id)}
                  />
                </div>

                <div className="card">
                  <div className="card-head">
                    <h2 className="card-title">Case Outcomes</h2>
                    <button
                      type="button"
                      className="link-muted"
                      onClick={() => go("cases")}
                    >
                      View more
                    </button>
                  </div>
                  <div className="tr-mini-pair">
                    <div>
                      <span>Urgent</span>
                      <strong>{urgentCount}</strong>
                    </div>
                    <div>
                      <span>Uncertain</span>
                      <strong>{data.cases.filter((c) => c.unsure).length}</strong>
                    </div>
                  </div>
                  <Donut
                    totalLabel="Total Cases"
                    totalValue={data.cases.length.toLocaleString()}
                    slices={[
                      { label: "Open", value: openCount, color: "#e53e1f" },
                      { label: "Frozen in full", value: fullyFrozenCount, color: "#991b1b" },
                      { label: "Partial", value: partialCount, color: "#f97316" },
                      { label: "Other", value: otherCount, color: "#d4d4d8" },
                    ]}
                  />
                </div>
              </div>

              {/* Bottom full-width list of cases with inline freeze progress */}
              <div className="card">
                <div className="card-head">
                  <h2 className="card-title">Recent Cases</h2>
                  <button
                    type="button"
                    className="link-muted"
                    onClick={() => go("cases")}
                  >
                    View all
                  </button>
                </div>
                {data.cases.length === 0 ? (
                  <p className="muted">
                    No cases recorded yet. Incoming Byte City runs will appear here automatically.
                  </p>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Case ID</th>
                          <th>Banks</th>
                          <th>Stolen</th>
                          <th>Frozen</th>
                          <th>Status</th>
                          <th>Freeze Progress</th>
                        </tr>
                      </thead>
                      <tbody>
                        {recentCases.map((c) => {
                          const pct =
                            (c.stolen ?? 0) > 0
                              ? Math.min(
                                  100,
                                  Math.round(((c.frozen ?? 0) / (c.stolen ?? 1)) * 100),
                                )
                              : 0;
                          const barColor =
                            pct >= 80
                              ? "#16a34a"
                              : pct >= 40
                                ? "#f59e0b"
                                : "#e53e1f";
                          return (
                            <tr
                              key={c.id}
                              className="clickable"
                              onClick={() => void openCase(c.id)}
                            >
                              <td>
                                <strong>{c.id}</strong>
                              </td>
                              <td>{(c.banks ?? []).join(", ")}</td>
                              <td>{formatMoney(c.stolen)}</td>
                              <td className="txt-green">{formatMoney(c.frozen)}</td>
                              <td>
                                <span className="pill purple">
                                  {label(c.outcome || c.status || "OPEN")}
                                </span>{" "}
                                {c.urgent && <span className="pill red">Urgent</span>}
                              </td>
                              <td>
                                <div className="prog-cell">
                                  <div className="prog-track">
                                    <span
                                      style={{
                                        width: `${pct}%`,
                                        background: barColor,
                                      }}
                                    />
                                  </div>
                                  <small>{pct}%</small>
                                </div>
                              </td>
                            </tr>
                          );
                        })}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            </>
          )}

          {tab === "cases" &&
            (selectedCase ? (
              <CaseDetail
                record={selectedCase}
                isOfficer={!isAdmin}
                onBack={() => {
                  setSelectedCase(null);
                  setActiveCaseId(null);
                  writeHash("cases");
                }}
                onOpenCase={(id) => void openCase(id)}
                onUpdated={() => {
                  void loadAll();
                  void openCase(selectedCase.id);
                }}
              />
            ) : (
              <>
                <div className="page-head">
                  <div>
                    <h1 className="page-title">Cases ({visibleCases.length})</h1>
                    <p className="page-sub">
                      Select any case to inspect its step-by-step reasoning, money map, freezes, and linked cases.
                    </p>
                  </div>
                  <div className="filter-pills">
                    <div className="search-box">
                      <Search size={15} />
                      <input
                        type="search"
                        aria-label="Search cases"
                        placeholder="Search case ID or bank…"
                        value={caseQuery}
                        onChange={(e) => setCaseQuery(e.target.value)}
                      />
                    </div>
                    {["ALL", "OPEN", "CLOSED", "URGENT", "UNSURE"].map((f) => (
                      <button
                        key={f}
                        type="button"
                        className={statusFilter === f ? "btn-purple" : "btn-outline"}
                        onClick={() => setStatusFilter(f)}
                      >
                        {label(f)}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="card">
                  {visibleCases.length === 0 ? (
                    <p className="muted">No cases match this filter.</p>
                  ) : (
                    <div className="table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>Case ID</th>
                            <th>Banks</th>
                            <th>Status / Flags</th>
                            <th>Stolen</th>
                            <th>Frozen</th>
                            <th>Steps</th>
                            <th>LLM Cost</th>
                          </tr>
                        </thead>
                        <tbody>
                          {visibleCases.map((c) => (
                            <tr
                              key={c.id}
                              className="clickable"
                              onClick={() => void openCase(c.id)}
                            >
                              <td>
                                <strong>{c.id}</strong>
                              </td>
                              <td>{(c.banks ?? []).join(" · ")}</td>
                              <td>
                                <span className="pill purple">
                                  {label(c.outcome || c.status || "OPEN")}
                                </span>{" "}
                                {c.urgent && <span className="pill red">Urgent</span>}{" "}
                                {c.unsure && <span className="pill amber">Unsure</span>}
                              </td>
                              <td>{formatMoney(c.stolen)}</td>
                              <td className="txt-green">{formatMoney(c.frozen)}</td>
                              <td>{c.steps?.length ?? 0}</td>
                              <td>{formatUsd(c.llm_cost_usd)}</td>
                            </tr>
                          ))}
                        </tbody>
                      </table>
                    </div>
                  )}
                </div>
              </>
            ))}

          {tab === "banks" && isAdmin && (
            <>
              <div className="page-head">
                <div>
                  <h1 className="page-title">Bank Portal Access</h1>
                  <p className="page-sub">
                    Approve pending fraud officers or suspend portal access. Suspending portal access does not stop automated case handling.
                  </p>
                </div>
              </div>
              <div className="card">
                {bankList.length === 0 ? (
                  <p className="muted">No bank officer accounts registered.</p>
                ) : (
                  <div className="table-wrap">
                    <table className="data-table">
                      <thead>
                        <tr>
                          <th>Bank</th>
                          <th>Officer Email</th>
                          <th>Status</th>
                          <th>Actions</th>
                        </tr>
                      </thead>
                      <tbody>
                        {bankList.map((b) => (
                          <tr key={b.id}>
                            <td>
                              <span className="bank-tag">{b.bank}</span>{" "}
                              {banks[b.bank] ?? b.bank}
                            </td>
                            <td>{b.email}</td>
                            <td>
                              <span
                                className={`pill ${
                                  b.status === "approved"
                                    ? "green"
                                    : b.status === "pending"
                                      ? "amber"
                                      : "red"
                                }`}
                              >
                                {label(b.status)}
                              </span>
                            </td>
                            <td>
                              <div className="row-actions">
                                {b.status !== "approved" && (
                                  <button
                                    type="button"
                                    className="btn-green"
                                    disabled={busyId === b.id}
                                    onClick={() => void toggleBank(b, "approved")}
                                  >
                                    <CheckCircle2 size={14} /> Approve
                                  </button>
                                )}
                                {b.status !== "suspended" && (
                                  <button
                                    type="button"
                                    className="btn-red"
                                    disabled={busyId === b.id}
                                    onClick={() => void toggleBank(b, "suspended")}
                                  >
                                    <XCircle size={14} /> Suspend
                                  </button>
                                )}
                              </div>
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                )}
              </div>
            </>
          )}

          {tab === "failures" && isAdmin && (
            <>
              <div className="page-head">
                <div>
                  <h1 className="page-title">Failures & Engine failures</h1>
                  <p className="page-sub">
                    Failed case steps and engine or event failures across all banks.
                  </p>
                </div>
              </div>
              <div className="detail-grid">
                <div className="card">
                  <h2 className="card-title">
                    Case Step Failures ({data.failures.length})
                  </h2>
                  {data.failures.length === 0 ? (
                    <p className="muted">No failed or rejected case steps.</p>
                  ) : (
                    <div className="list-stack">
                      {data.failures.map((f, i) => (
                        <div key={i} className="list-row">
                          <div>
                            <strong>
                              {f.case_id}
                              {f.kind ? ` · ${label(f.kind)}` : ""}
                            </strong>
                            <small title={f.at || undefined}>
                              {f.bank} {f.at ? `· ${cityTime(f.at, true)}` : ""}
                            </small>
                          </div>
                          <span className="pill red">{label(f.result)}</span>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
                <div className="card">
                  <h2 className="card-title">
                    Engine failures ({eventFailures.length})
                  </h2>
                  {eventFailures.length === 0 ? (
                    <p className="muted">No engine failures.</p>
                  ) : (
                    <div className="list-stack">
                      {eventFailures.map((e) => (
                        <div key={`${e.run_id}-${e.n}`} className="list-row">
                          <div>
                            <strong>
                              Run #{e.run_id} · Event #{e.n} ({label(e.kind)})
                            </strong>
                          </div>
                          <span className="pill amber">{label(e.reason)}</span>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              </div>
            </>
          )}

          {tab === "notices" && !isAdmin && (
            <>
              <div className="page-head">
                <div>
                  <h1 className="page-title">Bank Portal Notices</h1>
                  <p className="page-sub">
                    Notices inform customer answers immediately without redeployment. Portal notices do not authorize freezes.
                  </p>
                </div>
              </div>
              <div className="detail-grid">
                <div className="card">
                  <h2 className="card-title">
                    {editingNotice !== null ? "Edit Notice" : "Add Notice"}
                  </h2>
                  <form className="inline-form" onSubmit={saveNotice}>
                    <label htmlFor="notice-title">Title</label>
                    <input
                      id="notice-title"
                      maxLength={160}
                      value={noticeTitle}
                      onChange={(e) => setNoticeTitle(e.target.value)}
                      placeholder="e.g. Branch hours on Thursday"
                      required
                      disabled={noticeBusy}
                    />
                    <label htmlFor="notice-body">Details</label>
                    <textarea
                      id="notice-body"
                      rows={4}
                      maxLength={4000}
                      value={noticeBody}
                      onChange={(e) => setNoticeBody(e.target.value)}
                      placeholder="Write the notice details…"
                      required
                      disabled={noticeBusy}
                    />
                    <div className="row-actions">
                      <button
                        type="submit"
                        className="btn-purple"
                        disabled={noticeBusy}
                      >
                        <Plus size={14} />{" "}
                        {noticeBusy
                          ? "Saving…"
                          : editingNotice !== null
                            ? "Update notice"
                            : "Publish notice"}
                      </button>
                      {editingNotice !== null && (
                        <button
                          type="button"
                          className="btn-outline"
                          onClick={() => {
                            setEditingNotice(null);
                            setNoticeTitle("");
                            setNoticeBody("");
                          }}
                        >
                          Cancel
                        </button>
                      )}
                    </div>
                  </form>
                </div>

                <div className="card">
                  <h2 className="card-title">
                    Published Notices ({notices.length})
                  </h2>
                  {notices.length === 0 ? (
                    <p className="muted">No portal notices published yet.</p>
                  ) : (
                    <div className="list-stack">
                      {notices.map((n) => (
                        <div key={n.id} className="notice-card">
                          <div className="notice-head">
                            <strong>{n.title}</strong>
                            <div className="row-actions">
                              <button
                                type="button"
                                className="icon-btn"
                                aria-label={`Edit ${n.title}`}
                                onClick={() => {
                                  setEditingNotice(n.id);
                                  setNoticeTitle(n.title);
                                  setNoticeBody(n.body);
                                }}
                              >
                                <Pencil size={14} />
                              </button>
                              <button
                                type="button"
                                className="icon-btn danger"
                                aria-label={`Delete ${n.title}`}
                                disabled={busyId === n.id}
                                onClick={() => void removeNotice(n.id)}
                              >
                                <Trash2 size={14} />
                              </button>
                            </div>
                          </div>
                          <p>{n.body}</p>
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              </div>
            </>
          )}

          {tab === "documents" && (
            <>
              <div className="page-head">
                <div>
                  <h1 className="page-title">
                    Official Bank Documents ({visibleDocs.length})
                  </h1>
                  <p className="page-sub">
                    Read-only official City and bank policy documents.
                  </p>
                </div>
                <div className="search-box">
                  <Search size={15} />
                  <input
                    type="search"
                    aria-label="Search documents"
                    placeholder="Search doc ID, issuer, or title…"
                    value={docQuery}
                    onChange={(e) => setDocQuery(e.target.value)}
                  />
                </div>
              </div>
              <div className="card">
                {visibleDocs.length === 0 ? (
                  <p className="muted">
                    {documents.length === 0
                      ? "No official documents have been hydrated yet."
                      : "No documents match your search."}
                  </p>
                ) : (
                  <div className="doc-list">
                    {visibleDocs.map((d) => (
                      <details key={d.id} className="doc-item">
                        <summary>
                          <span className="bank-tag">{d.issuer}</span>
                          <strong>{d.title}</strong>
                          <small>{d.id}</small>
                        </summary>
                        <pre className="doc-body">
                          {d.body || "No inline text body available."}
                        </pre>
                      </details>
                    ))}
                  </div>
                )}
              </div>
            </>
          )}

        </main>
      </div>
    </div>
  );
}
