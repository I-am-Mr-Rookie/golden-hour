export type CaseStep = {
  n?: number | null;
  at?: string;
  bank?: string;
  kind?: string;
  title?: string;
  result?: string;
  reason?: string;
  unsure?: boolean | string | null;
  model?: string;
  input_tokens?: number | null;
  output_tokens?: number | null;
  cached_tokens?: number | null;
  estimated?: boolean;
  cost_usd?: number | null;
  documents: string[];
  evidence: string[];
};

export type CaseFreeze = {
  id?: string;
  bank?: string;
  account?: string;
  at?: string;
  amount?: number | null;
  status?: string;
  basis?: string;
  kind?: string;
};

export type MoneyLeg = {
  from?: string;
  to?: string;
  from_bank?: string;
  to_bank?: string;
  amount?: number | null;
  at?: string;
  ref?: string;
};

export type CaseCaller = {
  name?: string;
  bank?: string;
  message?: string;
  language?: string;
};

type CaseAccount = {
  bank?: string;
  account?: string;
  role?: string;
  why?: string[];
  evidence?: string[];
  frozen?: number | null;
};

type CaseTurn = {
  at?: string;
  bank?: string;
  from?: string;
  text?: string;
  evidence?: string[];
};

export type CaseCorrection = {
  id: number;
  bank: string;
  reason: string;
};

export type CaseRecord = {
  id: string;
  run?: string;
  status?: string;
  outcome?: string;
  urgent?: boolean;
  unsure?: boolean | string | null;
  stolen?: number | null;
  frozen?: number | null;
  cash_out?: number | null;
  llm_cost_usd: number;
  banks: string[];
  callers: CaseCaller[];
  accounts?: CaseAccount[] | null;
  talk?: CaseTurn[] | null;
  steps: CaseStep[];
  freezes: CaseFreeze[];
  money: MoneyLeg[];
  linked: string[];
  corrections: CaseCorrection[];
};

export type StepFailure = {
  case_id: string;
  bank?: string;
  at?: string;
  kind?: string;
  result?: string;
};

export type CasesResponse = {
  cases: CaseRecord[];
  total_cost_usd: number;
  failures: StepFailure[];
};

export type BankAccount = {
  id: number;
  bank: string;
  email: string;
  status: "pending" | "approved" | "suspended";
};

export type EventFailure = {
  run_id: number;
  n: number;
  kind: string;
  reason: string;
};

export type PortalNotice = {
  id: number;
  title: string;
  body: string;
};

export type PortalDocument = {
  id: string;
  issuer: string;
  title: string;
  body: string | null;
};

export type AiStatus = { enabled: boolean; reason?: string };

async function api<T>(
  path: string,
  method: "GET" | "POST" | "PUT" | "PATCH" | "DELETE" = "GET",
  body?: object,
): Promise<T> {
  const response = await fetch("/api/" + path, {
    method,
    signal: AbortSignal.timeout(15000),
    credentials: "same-origin",
    mode: "same-origin",
    redirect: "error",
    cache: "no-store",
    headers: body ? { "Content-Type": "application/json" } : undefined,
    body: body ? JSON.stringify(body) : undefined,
  });
  if (!response.ok) {
    const data = await response.json().catch(() => null);
    if (response.status === 409)
      throw new Error(
        data?.message || "This conflicts with an already approved bank account.",
      );
    if (response.status === 401)
      throw new Error("Your session expired. Sign in again to continue.");
    throw new Error(data?.message || "Could not complete the request.");
  }
  return response.json();
}

export const getCases = () => api<CasesResponse>("cases");
export const getCase = (id: string) =>
  api<CaseRecord>("cases/" + encodeURIComponent(id));
export const addCorrection = (id: string, reason: string) =>
  api<CaseCorrection>(
    "cases/" + encodeURIComponent(id) + "/corrections",
    "POST",
    { reason },
  );
export const getBanks = () => api<{ banks: BankAccount[] }>("banks");
export const setBankStatus = (id: number, status: "approved" | "suspended") =>
  api<BankAccount>("banks/" + id, "PATCH", { status });
export const getEventFailures = () =>
  api<{ failures: EventFailure[] }>("event-failures");
export const getAiStatus = () => api<AiStatus>("ai/status");
export const getNotices = () => api<{ notices: PortalNotice[] }>("notices");
export const createNotice = (title: string, body: string) =>
  api<PortalNotice>("notices", "POST", { title, body });
export const updateNotice = (id: number, title: string, body: string) =>
  api<PortalNotice>("notices/" + id, "PUT", { title, body });
export const deleteNotice = (id: number) =>
  api<{ ok: boolean }>("notices/" + id, "DELETE");
export const getDocuments = () =>
  api<{ documents: PortalDocument[] }>("documents");

const STATUS_LABELS: Record<string, string> = {
  OPEN: "Open",
  CLOSED: "Closed",
  RUN_ENDED: "Closed",
  LOST: "Lost",
  RECOVERED: "Frozen in full",
  PARTIAL: "Partially frozen",
  REJECTED: "Refused",
  RELEASED: "Released",
  RELEASE_REFUSED: "Release refused",
  DUPLICATE: "Duplicate",
  RELEASED_TO_VICTIM: "Frozen",
  ACTIVE: "Held",
  UNDER_REVIEW: "Under review",
  WAITING: "Waiting",
  CONFIRMED: "Confirmed",
  FROZEN: "Frozen",
  FAILED: "Failed",
  CLEAR: "Clear",
  NO_FREEZE: "Refused",
  SENT: "Sent",
  UNSURE: "Unsure",
  FULL: "Full freeze",
  PERMANENT: "Permanent freeze",
  TEMPORARY: "Temporary hold",
  ACCEPTED: "Accepted",
  APPROVED: "Approved",
  REFUSED: "Refused",
  VERIFIED: "Verified",
  HELD: "Withheld",
  PENDING: "Pending",
  RETRYING: "Retrying",
  WATCHING: "Watching",
  CAUTION: "Prior correction",
  UNVERIFIED: "Claim logged",
  QUEUED: "Queued",
  AVAILABLE: "Received",
  LATER: "Waiting on caller",
  MISSING: "Unavailable",
  REQUEST_FREEZE: "Freeze request",
  CONFIRM_FREEZE: "Confirm freeze",
  RELEASE_FREEZE: "Release freeze",
  HOLD_REVIEW: "Hold review",
  RULE_CHANGE: "Rule change",
  ASK_CALLER: "Ask caller",
  WATCH_ACCOUNT: "Watch account",
  ESCALATE: "Escalation",
  GUARD: "Guard check",
  JUDGE: "Judgment",
};

const MONTHS = [
  "Jan",
  "Feb",
  "Mar",
  "Apr",
  "May",
  "Jun",
  "Jul",
  "Aug",
  "Sep",
  "Oct",
  "Nov",
  "Dec",
];

export function label(value?: string | null): string {
  if (!value) return "";
  const trimmed = String(value).trim();
  if (!trimmed) return "";
  const key = trimmed.toUpperCase();
  if (STATUS_LABELS[key]) return STATUS_LABELS[key];
  const clean = trimmed.replaceAll("_", " ").toLowerCase();
  return clean.charAt(0).toUpperCase() + clean.slice(1);
}

export function cityTime(raw?: string | null, withDate = false): string {
  if (!raw) return "";
  const text = String(raw).trim();
  if (!text) return "";
  const iso = text.match(/^(\d{4})-(\d{2})-(\d{2})T(\d{2}:\d{2})/);
  if (iso) {
    if (!withDate) return iso[4];
    const month = MONTHS[Number(iso[2]) - 1];
    const day = Number(iso[3]);
    return month && day ? `${day} ${month} ${iso[4]}` : `${iso[1]}-${iso[2]}-${iso[3]} ${iso[4]}`;
  }
  const afterT = text.match(/T(\d{2}:\d{2})/);
  if (afterT) return afterT[1];
  const hm = text.match(/^(\d{2}:\d{2})(?::\d{2})?/);
  if (hm) return hm[1];
  return text;
}

export function formatCaseStatus(status?: string | null) {
  return label(status);
}

export function formatMoney(amount?: number | null) {
  const n = typeof amount === "number" && Number.isFinite(amount) ? amount : 0;
  return n.toLocaleString("en-US", { maximumFractionDigits: 0 }) + " Tk";
}

export function formatUsd(cost?: number | null) {
  const n = typeof cost === "number" && Number.isFinite(cost) ? cost : 0;
  return "$" + (n < 1 && n > 0 ? n.toFixed(4) : n.toFixed(2));
}
