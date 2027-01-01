import { useState, type FormEvent } from "react";
import {
  AlertTriangle,
  ArrowLeft,
  DollarSign,
  FileText,
  Link2,
  MessageSquare,
  Send,
  ShieldAlert,
  ShieldCheck,
  TrendingDown,
} from "lucide-react";
import { banks } from "../lib/session";
import {
  addCorrection,
  cityTime,
  formatMoney,
  formatUsd,
  label,
  type CaseRecord,
} from "../lib/api";
import { MoneyMap, Ring } from "./Charts";

export function CaseDetail({
  record,
  isOfficer,
  onBack,
  onOpenCase,
  onUpdated,
}: {
  record: CaseRecord;
  isOfficer: boolean;
  onBack: () => void;
  onOpenCase: (id: string) => void;
  onUpdated: () => void;
}) {
  const [reason, setReason] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [saved, setSaved] = useState(false);

  const stolen = typeof record.stolen === "number" && Number.isFinite(record.stolen) ? record.stolen : 0;
  const frozen = typeof record.frozen === "number" && Number.isFinite(record.frozen) ? record.frozen : 0;
  const known = (n: number | null | undefined): n is number =>
    typeof n === "number" && Number.isFinite(n) && n >= 0;
  const cashOut = known(record.cash_out) ? record.cash_out : null;
  const gap = known(record.stolen) && known(record.frozen) ? stolen - frozen : null;
  const excess = gap !== null && cashOut !== null ? cashOut - gap : null;
  const pct = stolen > 0 ? (frozen / stolen) * 100 : 0;
  const caseBanks = record.banks ?? [];
  const linked = record.linked ?? [];
  const money = record.money ?? [];
  const freezes = record.freezes ?? [];
  const steps = record.steps ?? [];
  const callers = record.callers ?? [];
  const corrections = record.corrections ?? [];
  const recordUnsureText =
    typeof record.unsure === "string" ? record.unsure.trim() : "";
  const recordUnsure = Boolean(recordUnsureText || record.unsure === true);
  const accounts = record.accounts ?? [];
  const talk = record.talk ?? [];

  async function submitCorrection(e: FormEvent) {
    e.preventDefault();
    if (!reason.trim() || busy) return;
    setBusy(true);
    setError("");
    setSaved(false);
    try {
      await addCorrection(record.id, reason.trim());
      setReason("");
      setSaved(true);
      onUpdated();
    } catch (err) {
      setError(
        err instanceof Error ? err.message : "Could not save correction.",
      );
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="case-detail">
      {/* Case Executive Banner */}
      <div className="case-banner">
        <div className="case-banner-main">
          <button type="button" className="back-btn" onClick={onBack}>
            <ArrowLeft size={15} /> Back to cases
          </button>
          <div className="case-title-row">
            <h1>{record.id}</h1>
            {record.status && (
              <span className="pill purple">{label(record.status)}</span>
            )}
            {record.outcome && (
              <span className="pill cyan">{label(record.outcome)}</span>
            )}
            {record.urgent && (
              <span className="pill red">
                <AlertTriangle size={12} /> Urgent
              </span>
            )}
            {recordUnsure && (
              <span className="pill amber" title={recordUnsureText || undefined}>
                <ShieldAlert size={12} />{" "}
                {recordUnsureText ? `Uncertain: ${recordUnsureText}` : "Uncertain"}
              </span>
            )}
          </div>
          <div className="case-meta-row">
            <span className="meta-label">Participating banks:</span>
            {caseBanks.map((b) => (
              <span key={b} className="bank-tag">
                {b} · {banks[b] ?? b}
              </span>
            ))}
            {linked.length > 0 && (
              <>
                <span className="meta-sep" />
                <span className="meta-label">Linked:</span>
                {linked.map((id) => (
                  <button
                    key={id}
                    type="button"
                    className="chip-btn"
                    onClick={() => onOpenCase(id)}
                  >
                    <Link2 size={13} /> {id}
                  </button>
                ))}
              </>
            )}
          </div>
        </div>

        <div className="case-banner-ring">
          <div>
            <span>Freeze Coverage</span>
            <strong>
              {formatMoney(frozen)} / {formatMoney(stolen)}
            </strong>
          </div>
          <Ring percent={pct} />
        </div>
      </div>

      {/* 4 KPI Strip matching ynex Dashboard language */}
      <div className="detail-kpis">
        <div className="card kpi">
          <div className="kpi-top">
            <span className="kpi-icon red">
              <TrendingDown size={18} />
            </span>
            <div>
              <span className="kpi-label">Reported Stolen</span>
              <strong className="kpi-num">{formatMoney(stolen)}</strong>
            </div>
          </div>
        </div>
        <div className="card kpi">
          <div className="kpi-top">
            <span className="kpi-icon green">
              <ShieldCheck size={18} />
            </span>
            <div>
              <span className="kpi-label">Total Frozen</span>
              <strong className="kpi-num txt-green">
                {formatMoney(frozen)}
              </strong>
            </div>
          </div>
        </div>
        <div className="card kpi">
          <div className="kpi-top">
            <span className="kpi-icon amber">
              <AlertTriangle size={18} />
            </span>
            <div>
              <span className="kpi-label">Not frozen</span>
              <strong className="kpi-num txt-red">
                {gap === null || gap < 0 ? "Review" : formatMoney(gap)}
              </strong>
            </div>
          </div>
        </div>
        <div className="card kpi">
          <div className="kpi-top">
            <span className="kpi-icon purple">
              <DollarSign size={18} />
            </span>
            <div>
              <span className="kpi-label">Estimated LLM Cost</span>
              <strong className="kpi-num txt-purple">
                {formatUsd(record.llm_cost_usd)}
              </strong>
            </div>
          </div>
        </div>
      </div>

      {/* Money Map Graph */}
      <div className="card">
        <div className="card-head">
          <h2 className="card-title">Money Map</h2>
          <span className="muted">
            {money.length} transfer leg
            {money.length === 1 ? "" : "s"} · {freezes.length}{" "}
            freeze{freezes.length === 1 ? "" : "s"}
          </span>
        </div>
        <p className="muted">
          Traced cash withdrawals: {cashOut === null ? "Unavailable" : formatMoney(cashOut)}.
          {" "}Withdrawals show account activity and may include other funds.
          {" "}Do not add them to current freezes to calculate the loss.
        </p>
        {gap !== null && gap < 0 ? (
          <p className="txt-red">Review holds: frozen funds exceed the report by {formatMoney(-gap)}.</p>
        ) : excess !== null && excess > 0 ? (
          <p className="txt-red">
            Withdrawals exceed the unfrozen amount by {formatMoney(excess)}.
            {" "}Check the bank records before attributing these withdrawals to the theft.
          </p>
        ) : null}
        <MoneyMap money={money} freezes={freezes} />
      </div>

      <div className="detail-grid">
        <section className="card">
          <h2 className="card-title">Account verdicts</h2>
          {accounts.length === 0 ? (
            <p className="muted">No account verdicts available.</p>
          ) : (
            <div className="list-stack">
              {accounts.map((account, i) => (
                <div className="caller-card" key={i}>
                  <div className="caller-head">
                    {account.bank && <span className="bank-tag">{account.bank}</span>}
                    {account.account && <strong>{account.account}</strong>}
                    <span className="pill purple">{label(account.role) || "Verdict unavailable"}</span>
                    {account.frozen != null && account.frozen > 0 && (
                      <span className="pill green">Frozen {formatMoney(account.frozen)}</span>
                    )}
                  </div>
                  {account.why?.map((reason, j) => <p key={j}>{reason}</p>)}
                  {!!account.evidence?.length && <p>Evidence: {account.evidence.join(", ")}</p>}
                </div>
              ))}
            </div>
          )}
        </section>
        <section className="card">
          <h2 className="card-title">Conversation</h2>
          {talk.length === 0 ? (
            <p className="muted">No conversation recorded.</p>
          ) : (
            <div className="list-stack">
              {talk.map((turn, i) => (
                <div className="caller-card" key={i}>
                  <div className="caller-head">
                    <strong>{turn.from === "US" ? "Desk" : turn.from === "CALLER" ? "Caller" : turn.from || "Speaker"}</strong>
                    {turn.bank && <span className="bank-tag">{turn.bank}</span>}
                    {turn.at && (
                      <time className="step-time" title={turn.at}>
                        {cityTime(turn.at)}
                      </time>
                    )}
                  </div>
                  {turn.text && <p>{turn.text}</p>}
                  {!!turn.evidence?.length && <p>Evidence: {turn.evidence.join(", ")}</p>}
                </div>
              ))}
            </div>
          )}
        </section>
      </div>

      {/* Investigation Timeline + Context Rail */}
      <div className="detail-grid">
        <div className="card">
          <div className="card-head">
            <h2 className="card-title">
              Investigation Steps ({steps.length})
            </h2>
          </div>
          {steps.length === 0 ? (
            <p className="muted">No steps recorded yet.</p>
          ) : (
            <ol className="step-list">
              {steps.map((s, i) => {
                const failed =
                  s.kind !== "CLOSE" &&
                  ["FAILED", "ERROR", "REJECTED"].includes(s.result ?? "");
                const unsureText =
                  typeof s.unsure === "string" ? s.unsure.trim() : "";
                const isUnsure = Boolean(unsureText || s.unsure === true);
                const tone = failed ? "red" : isUnsure ? "amber" : "green";
                const docs = s.documents ?? [];
                const ev = s.evidence ?? [];
                const inputTokens =
                  typeof s.input_tokens === "number" && Number.isFinite(s.input_tokens)
                    ? s.input_tokens
                    : null;
                const outputTokens =
                  typeof s.output_tokens === "number" && Number.isFinite(s.output_tokens)
                    ? s.output_tokens
                    : null;
                const costUsd =
                  typeof s.cost_usd === "number" && Number.isFinite(s.cost_usd)
                    ? s.cost_usd
                    : null;
                return (
                  <li key={i} className={`step-card tone-${tone}`}>
                    <div className="step-index">{s.n ?? i + 1}</div>
                    <div className="step-body">
                      <div className="step-head">
                        <div>
                          <strong>
                            {s.title || label(s.kind) || `Step ${i + 1}`}
                          </strong>
                          {s.kind && (
                            <span className="step-kind">{label(s.kind)}</span>
                          )}
                        </div>
                        <div className="timeline-meta">
                          {s.bank && <span className="bank-tag">{s.bank}</span>}
                          {s.result && (
                            <span className={`pill ${tone}`}>{label(s.result)}</span>
                          )}
                          {isUnsure && (
                            <span className="pill amber">Unsure</span>
                          )}
                          {s.at && (
                            <span className="step-time" title={s.at}>
                              {cityTime(s.at)}
                            </span>
                          )}
                        </div>
                      </div>
                      {s.reason && <p className="step-reason">{s.reason}</p>}
                      {unsureText && (
                        <p className="step-reason">Unsure: {unsureText}</p>
                      )}
                      {(docs.length > 0 || ev.length > 0) && (
                        <div className="step-tags">
                          {docs.map((d, j) => (
                            <span key={"d" + j} className="tag doc">
                              <FileText size={11} /> {d}
                            </span>
                          ))}
                          {ev.map((e, j) => (
                            <span key={"e" + j} className="tag ev">
                              Evidence: {e}
                            </span>
                          ))}
                        </div>
                      )}
                      {(s.model || inputTokens != null || outputTokens != null || (costUsd != null && costUsd > 0)) && (
                        <div className="step-foot">
                          <span>{s.model || "LLM"}</span>
                          {inputTokens != null && (
                            <span>{inputTokens.toLocaleString()} input tokens</span>
                          )}
                          {outputTokens != null && (
                            <span>{outputTokens.toLocaleString()} output tokens</span>
                          )}
                          {costUsd != null && <strong>{formatUsd(costUsd)}</strong>}
                        </div>
                      )}
                    </div>
                  </li>
                );
              })}
            </ol>
          )}
        </div>

        <div className="detail-side">
          <div className="card">
            <h2 className="card-title">
              Caller Reports ({callers.length})
            </h2>
            {callers.length === 0 ? (
              <p className="muted">No caller messages visible for your scope.</p>
            ) : (
              <div className="list-stack">
                {callers.map((c, i) => (
                  <div key={i} className="caller-card">
                    <div className="caller-head">
                      <MessageSquare size={14} className="txt-purple" />
                      <strong>{c.name || "Caller"}</strong>
                      {c.bank && <span className="bank-tag">{c.bank}</span>}
                      {c.language && (
                        <span className="pill cyan">{c.language}</span>
                      )}
                    </div>
                    {c.message && <p className="caller-msg">“{c.message}”</p>}
                  </div>
                ))}
              </div>
            )}
          </div>

          <div className="card">
            <h2 className="card-title">Freezes ({freezes.length})</h2>
            {freezes.length === 0 ? (
              <p className="muted">No freezes recorded.</p>
            ) : (
              <div className="list-stack">
                {freezes.map((f, i) => (
                  <div key={i} className="freeze-card">
                    <div className="freeze-top">
                      <div>
                        <span className="bank-tag">{f.bank}</span>{" "}
                        <strong>{f.account || f.id || "Account"}</strong>
                      </div>
                      <strong className="txt-green">
                        {formatMoney(f.amount)}
                      </strong>
                    </div>
                    <div className="freeze-meta">
                      <span title={f.at || undefined}>
                        {label(f.basis) || label(f.kind) || "Freeze"}
                        {f.at ? ` · ${cityTime(f.at)}` : ""}
                      </span>
                      {f.status && (
                        <span className="pill green">{label(f.status)}</span>
                      )}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>

          <div className="card">
            <h2 className="card-title">
              Officer Corrections ({corrections.length})
            </h2>
            {corrections.length === 0 && !isOfficer && (
              <p className="muted">No officer corrections submitted.</p>
            )}
            {corrections.length > 0 && (
              <div className="list-stack">
                {corrections.map((c) => (
                  <div key={c.id} className="correction-item">
                    <span className="bank-tag">{c.bank}</span>
                    <p>{c.reason}</p>
                  </div>
                ))}
              </div>
            )}
            {isOfficer && (
              <form className="inline-form" onSubmit={submitCorrection}>
                <label htmlFor="correction-reason">
                  Flag a decision & explain why
                </label>
                <textarea
                  id="correction-reason"
                  rows={3}
                  maxLength={2000}
                  value={reason}
                  onChange={(e) => setReason(e.target.value)}
                  placeholder="Explain what should change in similar future cases…"
                  required
                  disabled={busy}
                />
                {error && (
                  <div className="problem" role="alert">
                    {error}
                  </div>
                )}
                {saved && <p className="ok-note">Correction recorded.</p>}
                <button type="submit" className="btn-purple" disabled={busy}>
                  <Send size={14} /> {busy ? "Saving…" : "Submit correction"}
                </button>
              </form>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
