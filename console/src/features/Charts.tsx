import { banks } from "../lib/session";
import { cityTime, formatMoney, type CaseFreeze, type MoneyLeg } from "../lib/api";

export function Ring({ percent }: { percent?: number | null }) {
  const safe = typeof percent === "number" && Number.isFinite(percent) ? percent : 0;
  const clamped = Math.max(0, Math.min(100, Math.round(safe)));
  const r = 30;
  const c = 2 * Math.PI * r;
  const offset = c * (1 - clamped / 100);
  return (
    <svg className="ring" viewBox="0 0 76 76" aria-label={`${clamped}%`}>
      <circle cx="38" cy="38" r={r} className="ring-bg" />
      <circle
        cx="38"
        cy="38"
        r={r}
        className="ring-fg"
        strokeDasharray={c}
        strokeDashoffset={offset}
        transform="rotate(-90 38 38)"
      />
      <text x="38" y="42" textAnchor="middle" className="ring-txt">
        {clamped}%
      </text>
    </svg>
  );
}

export function AreaChart({
  values,
  labels,
}: {
  values: (number | null | undefined)[];
  labels: string[];
}) {
  const pts = values.map((value) =>
    typeof value === "number" && Number.isFinite(value) && value > 0 ? value : 0,
  );
  const count = pts.length;
  const max = Math.max(...pts, 1);
  const w = 520;
  const h = 160;
  const padTop = 18;
  const padBottom = 8;
  const chartH = h - padTop - padBottom;
  const slotW = count > 0 ? w / count : w;
  const barW = Math.min(48, Math.max(16, slotW * 0.56));

  return (
    <div className="area-wrap">
      <svg className="area-svg" viewBox={`0 0 ${w} ${h}`} preserveAspectRatio="none" role="img" aria-label="Frozen amounts for top cases">
        {pts.map((v, i) => {
          const barH = v > 0 ? Math.max(4, (v / max) * chartH) : 2;
          const x = i * slotW + (slotW - barW) / 2;
          const y = h - padBottom - barH;
          const lbl = labels[i] ?? `Case ${i + 1}`;
          return (
            <g key={i}>
              <title>{`${lbl}: ${formatMoney(v)}`}</title>
              <rect
                x={x}
                y={padTop}
                width={barW}
                height={chartH}
                rx={6}
                fill="#f4f4f5"
              />
              <rect
                x={x}
                y={y}
                width={barW}
                height={barH}
                rx={6}
                fill={v > 0 ? "#d9381e" : "#e4e4e7"}
              />
            </g>
          );
        })}
      </svg>
      {labels.length > 0 && (
        <div
          className="area-labels"
          style={{
            display: "grid",
            gridTemplateColumns: `repeat(${labels.length}, minmax(0, 1fr))`,
            textAlign: "center",
          }}
        >
          {labels.map((l, i) => (
            <span key={i} title={l}>{l}</span>
          ))}
        </div>
      )}
    </div>
  );
}

export type DonutSlice = { label: string; value: number; color: string };

export function Donut({
  slices,
  totalLabel,
  totalValue,
}: {
  slices: DonutSlice[];
  totalLabel: string;
  totalValue: string;
}) {
  const total = slices.reduce(
    (sum, s) => sum + (typeof s.value === "number" && Number.isFinite(s.value) ? s.value : 0),
    0,
  );
  const r = 60;
  const c = 2 * Math.PI * r;
  let acc = 0;
  return (
    <div className="donut-wrap">
      <svg className="donut" viewBox="0 0 160 160" role="img" aria-label={totalLabel}>
        <circle cx="80" cy="80" r={r} fill="none" stroke="#eef0f7" strokeWidth="18" />
        {total > 0 &&
          slices.map((s) => {
            if (s.value <= 0) return null;
            const len = (s.value / total) * c;
            const dashOffset = -acc;
            acc += len;
            return (
              <circle
                key={s.label}
                cx="80"
                cy="80"
                r={r}
                fill="none"
                stroke={s.color}
                strokeWidth="18"
                strokeDasharray={`${len} ${c - len}`}
                strokeDashoffset={dashOffset}
                transform="rotate(-90 80 80)"
              />
            );
          })}
        <text x="80" y="72" textAnchor="middle" className="donut-sub">
          {totalLabel}
        </text>
        <text x="80" y="96" textAnchor="middle" className="donut-val">
          {totalValue}
        </text>
      </svg>
      <div className="donut-legend">
        {slices.map((s) => (
          <div key={s.label} className="legend-item">
            <span>
              <i style={{ background: s.color }} />
              {s.label}
            </span>
            <strong>
              {(typeof s.value === "number" && Number.isFinite(s.value) ? s.value : 0).toLocaleString()}
            </strong>
          </div>
        ))}
      </div>
    </div>
  );
}

type GraphNode = {
  key: string;
  bank: string;
  account: string;
  col: number;
  inAmount: number;
  outAmount: number;
  frozen: number;
  isCash: boolean;
  isOrigin: boolean;
};

export function MoneyMap({
  money,
  freezes,
}: {
  money: MoneyLeg[];
  freezes: CaseFreeze[];
}) {
  if (!money.length && !freezes.length)
    return <p className="muted">No transfer legs recorded for this case yet.</p>;

  // Map active/confirmed/under-review frozen amounts by bank+account and by bank fallback.
  const frozenByKey = new Map<string, number>();
  const frozenByBank = new Map<string, number>();
  for (const f of freezes) {
    if (!f || !f.bank) continue;
    const status = (f.status ?? "").toUpperCase();
    if (
      status === "ACTIVE" ||
      status === "CONFIRMED" ||
      status === "UNDER_REVIEW" ||
      status === "RELEASED_TO_VICTIM" ||
      status === "FROZEN"
    ) {
      const amt = typeof f.amount === "number" && Number.isFinite(f.amount) ? f.amount : 0;
      if (f.account) {
        const k = `${f.bank}:${f.account}`;
        frozenByKey.set(k, (frozenByKey.get(k) ?? 0) + amt);
      }
      frozenByBank.set(f.bank, (frozenByBank.get(f.bank) ?? 0) + amt);
    }
  }

  const nodeMap = new Map<string, GraphNode>();
  const edges: {
    from: string;
    to: string;
    amount: number;
    at: string;
    ref?: string;
    isCash: boolean;
  }[] = [];

  function ensureNode(bankRaw?: string, accountRaw?: string) {
    const isCash = accountRaw === "CASH" || bankRaw === "CASH";
    const bank = isCash ? "CASH" : (bankRaw ?? "EXTERNAL");
    const account = isCash ? "Cash-out" : (accountRaw ?? "");
    const key = isCash ? "CASH" : `${bank}:${account}`;
    let node = nodeMap.get(key);
    if (!node) {
      node = {
        key,
        bank,
        account,
        col: 0,
        inAmount: 0,
        outAmount: 0,
        frozen: 0,
        isCash,
        isOrigin: false,
      };
      nodeMap.set(key, node);
    }
    return node;
  }

  for (const leg of money) {
    const from = ensureNode(leg.from_bank, leg.from);
    const to = ensureNode(leg.to_bank, leg.to);
    const amount = typeof leg.amount === "number" && Number.isFinite(leg.amount) ? leg.amount : 0;
    from.outAmount += amount;
    to.inAmount += amount;
    edges.push({
      from: from.key,
      to: to.key,
      amount,
      at: leg.at ?? "",
      ref: leg.ref,
      isCash: to.isCash,
    });
  }

  // Assign topological columns (BFS from sources with inAmount === 0).
  const nodes = Array.from(nodeMap.values());
  const usedBankFreeze = new Set<string>();
  for (const n of nodes) {
    n.isOrigin = n.inAmount === 0 && n.outAmount > 0;
    const exact = frozenByKey.get(n.key);
    if (exact) {
      n.frozen = exact;
      usedBankFreeze.add(n.bank);
    }
  }
  for (const n of nodes) {
    if (!n.frozen && !n.isOrigin && !n.isCash && !usedBankFreeze.has(n.bank)) {
      const bankAmt = frozenByBank.get(n.bank);
      if (bankAmt) {
        n.frozen = bankAmt;
        usedBankFreeze.add(n.bank);
      }
    }
  }

  // Compute column depth up to 4 hops safely (handles cycles).
  for (let pass = 0; pass < 4; pass++) {
    for (const e of edges) {
      const a = nodeMap.get(e.from);
      const b = nodeMap.get(e.to);
      if (a && b && b.col <= a.col && b.col < 3) {
        b.col = a.col + 1;
      }
    }
  }

  const cols = new Map<number, GraphNode[]>();
  for (const n of nodes) {
    const list = cols.get(n.col) ?? [];
    list.push(n);
    cols.set(n.col, list);
  }
  const colIndices = Array.from(cols.keys()).sort((a, b) => a - b);
  const maxRows = Math.max(...Array.from(cols.values()).map((l) => l.length), 1);

  const nodeW = 150;
  const nodeH = 82;
  const colGap = 108;
  const rowGap = 24;
  const padX = 20;
  const padY = 20;
  const svgW = Math.max(
    600,
    padX * 2 + colIndices.length * nodeW + Math.max(0, colIndices.length - 1) * colGap,
  );
  const svgH = Math.max(180, padY * 2 + maxRows * nodeH + (maxRows - 1) * rowGap);
  const minSvgW = colIndices.length >= 3 ? 720 : Math.min(svgW, 600);

  const pos = new Map<string, { x: number; y: number }>();
  colIndices.forEach((cIdx, visualCol) => {
    const list = cols.get(cIdx)!;
    const colHeight = list.length * nodeH + (list.length - 1) * rowGap;
    const startY = (svgH - colHeight) / 2;
    list.forEach((n, rowIdx) => {
      pos.set(n.key, {
        x: padX + visualCol * (nodeW + colGap),
        y: startY + rowIdx * (nodeH + rowGap),
      });
    });
  });

  return (
    <div className="mm-shell" aria-label="Money map">
      <div className="mm-legend">
        <span><i style={{ background: "#18181b" }} /> Origin</span>
        <span><i style={{ background: "#d97706" }} /> Transfer</span>
        <span><i style={{ background: "#16a34a" }} /> Frozen</span>
        <span><i style={{ background: "#e53e1f" }} /> Cash-out</span>
      </div>
      <div className="mm-scroll">
        <svg
          className="mm-svg"
          viewBox={`0 0 ${svgW} ${svgH}`}
          style={{ width: "100%", minWidth: `${minSvgW}px`, height: "auto" }}
        >
          <defs>
            <marker id="arrow-cyan" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
              <path d="M 0 1 L 10 5 L 0 9 z" fill="#71717a" />
            </marker>
            <marker id="arrow-red" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
              <path d="M 0 1 L 10 5 L 0 9 z" fill="#e53e1f" />
            </marker>
            <marker id="arrow-green" viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
              <path d="M 0 1 L 10 5 L 0 9 z" fill="#16a34a" />
            </marker>
          </defs>

          {edges.map((e, idx) => {
            const p1 = pos.get(e.from);
            const p2 = pos.get(e.to);
            if (!p1 || !p2) return null;
            const toNode = nodeMap.get(e.to);
            const x1 = p1.x + nodeW;
            const y1 = p1.y + nodeH / 2;
            const x2 = p2.x - 4;
            const y2 = p2.y + nodeH / 2;
            const dx = Math.max(40, (x2 - x1) * 0.5);
            const d = `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`;
            const midX = (x1 + x2) / 2;
            const midY = (y1 + y2) / 2;
            const stroke = e.isCash
              ? "#e53e1f"
              : toNode && toNode.frozen > 0
                ? "#16a34a"
                : "#71717a";
            const marker = e.isCash
              ? "url(#arrow-red)"
              : toNode && toNode.frozen > 0
                ? "url(#arrow-green)"
                : "url(#arrow-cyan)";
            const shortAt = cityTime(e.at);
            const edgeLabel = `${formatMoney(e.amount)}${shortAt ? ` · ${shortAt}` : ""}`;
            const fullEdgeText = [
              formatMoney(e.amount),
              e.at || "",
              e.ref || "",
            ]
              .filter(Boolean)
              .join(" · ");
            const pillW = Math.min(colGap - 4, Math.max(72, edgeLabel.length * 5.2 + 12));
            return (
              <g key={idx}>
                <title>{fullEdgeText}</title>
                <path
                  d={d}
                  fill="none"
                  stroke={stroke}
                  strokeWidth="2.2"
                  strokeOpacity="0.85"
                  markerEnd={marker}
                />
                <rect
                  x={midX - pillW / 2}
                  y={midY - 11}
                  width={pillW}
                  height={20}
                  rx={10}
                  fill="#ffffff"
                  stroke={stroke}
                  strokeWidth="1.1"
                />
                <text
                  x={midX}
                  y={midY + 3}
                  textAnchor="middle"
                  className="mm-edge-txt"
                  fill={stroke}
                >
                  {edgeLabel}
                </text>
              </g>
            );
          })}

          {nodes.map((n) => {
            const p = pos.get(n.key);
            if (!p) return null;
            const accent = n.isCash
              ? "#e53e1f"
              : n.frozen > 0
                ? "#16a34a"
                : n.isOrigin
                  ? "#18181b"
                  : "#d97706";
            const bg = n.isCash
              ? "#fff5f3"
              : n.frozen > 0
                ? "#f4fbf7"
                : "#ffffff";
            const title = banks[n.bank] ?? (n.isCash ? "Cash-out" : n.bank);
            const sub = n.isCash
              ? `Withdrawn ${formatMoney(n.inAmount)}`
              : n.frozen > 0
                ? `Frozen ${formatMoney(n.frozen)}`
                : n.isOrigin
                  ? `Outflow ${formatMoney(n.outAmount)}`
                  : `Received ${formatMoney(n.inAmount)}`;
            const acctLabel =
              n.account && !n.isCash
                ? n.account.length > 13
                  ? n.account.slice(0, 12) + "…"
                  : n.account
                : "";
            const fullNodeText = [n.bank, n.account && !n.isCash ? n.account : "", title, sub]
              .filter(Boolean)
              .join(" · ");
            return (
              <g key={n.key} transform={`translate(${p.x}, ${p.y})`}>
                <title>{fullNodeText}</title>
                <rect
                  width={nodeW}
                  height={nodeH}
                  rx={10}
                  fill={bg}
                  stroke={accent}
                  strokeWidth={n.frozen > 0 || n.isCash ? "1.6" : "1.1"}
                />
                <rect width={5} height={nodeH} rx={2.5} fill={accent} />
                <rect x={12} y={10} width={40} height={18} rx={5} fill={accent} fillOpacity="0.14" />
                <text x={32} y={23} textAnchor="middle" className="mm-code" fill={accent}>
                  {n.bank}
                </text>
                {acctLabel && (
                  <text x={58} y={23} className="mm-acct">
                    {acctLabel}
                  </text>
                )}
                <text x={12} y={46} className="mm-title">
                  {title}
                </text>
                <text x={12} y={66} className="mm-sub" fill={accent}>
                  {sub}
                </text>
              </g>
            );
          })}
        </svg>
      </div>
    </div>
  );
}
