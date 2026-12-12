import { useEffect, useMemo, useRef, useState } from "react";
import { EQ_DB, FLAT, HIGH_CUTS, HIGH_HZ, LOW_CUTS, LOW_HZ, MID_HZ, eqSummary, hz, isActive, response, sameEq } from "./eq";
import { t } from "./i18n";
import { Pro } from "./mode";
import type { EqSettings, TonePreset } from "./types";

const W = 320;
const H = 96;
const F_LO = 20;
const F_HI = 20000;
const RANGE = 15; // dB shown above and below 0
const FREQS = Array.from({ length: 121 }, (_, i) => F_LO * (F_HI / F_LO) ** (i / 120));
const xOf = (f: number) => (Math.log(f / F_LO) / Math.log(F_HI / F_LO)) * W;
const yOf = (db: number) => H / 2 - (Math.max(-RANGE, Math.min(RANGE, db)) / RANGE) * (H / 2 - 4);

/** The EQ's response, 20 Hz–20 kHz on a log axis, ±15 dB. */
function Curve({ eq }: { eq: EqSettings }) {
  const pts = useMemo(() => {
    const r = response(eq, FREQS);
    return FREQS.map((f, i) => `${xOf(f).toFixed(1)},${yOf(r[i]).toFixed(1)}`).join(" ");
  }, [eq]);
  return (
    <svg className="tone-curve" viewBox={`0 0 ${W} ${H}`} role="img" aria-label={t.tone.curveLabel}>
      {[100, 1000, 10000].map((f) => (
        <g key={f}>
          <line x1={xOf(f)} x2={xOf(f)} y1={0} y2={H} className="grid" />
          <text x={xOf(f) + 3} y={H - 4} className="axis">
            {hz(f)}
          </text>
        </g>
      ))}
      {[-12, -6, 6, 12].map((db) => (
        <line key={db} x1={0} x2={W} y1={yOf(db)} y2={yOf(db)} className="grid faint" />
      ))}
      <line x1={0} x2={W} y1={yOf(0)} y2={yOf(0)} className="grid" />
      <text x={3} y={yOf(12) + 10} className="axis">
        +12 dB
      </text>
      <text x={3} y={yOf(-12) - 3} className="axis">
        −12 dB
      </text>
      <polyline points={pts} className="line" />
    </svg>
  );
}

/** One band: gain slider and its frequency. */
function Band({
  id,
  label,
  db,
  f,
  range,
  disabled,
  onDb,
  onF,
  onDone,
}: {
  id: string;
  label: string;
  db: number;
  f: number;
  range: [number, number];
  disabled: boolean;
  onDb: (v: number) => void;
  onF: (v: number) => void;
  onDone: () => void;
}) {
  // arrow keys: one render after the keys stop, not one per press
  const timer = useRef<number>(0);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  const onKeyDone = () => {
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(onDone, 400);
  };
  const [fDraft, setFDraft] = useState(String(f));
  useEffect(() => setFDraft(String(f)), [f]);
  const commitF = () => {
    const v = Number(fDraft);
    if (Number.isFinite(v) && v >= range[0] && v <= range[1] && v !== f) {
      onF(v);
      onDone();
    } else setFDraft(String(f));
  };
  return (
    <div className="tone-band">
      <label htmlFor={`${id}-db`}>{label}</label>
      <input
        id={`${id}-db`}
        type="range"
        min={EQ_DB[0]}
        max={EQ_DB[1]}
        step={0.5}
        value={db}
        disabled={disabled}
        onChange={(e) => onDb(Number(e.target.value))}
        onPointerUp={onDone}
        onKeyUp={onKeyDone}
        onDoubleClick={() => (onDb(0), onDone())}
      />
      <span className="mono small-text tone-db">{t.tone.db(db)}</span>
      <span className="small-text muted">@</span>
      <input
        className="tone-hz"
        type="number"
        aria-label={t.tone.freqOf(label)}
        min={range[0]}
        max={range[1]}
        step={10}
        value={fDraft}
        disabled={disabled}
        onChange={(e) => setFDraft(e.target.value)}
        onBlur={commitF}
        onKeyDown={(e) => e.key === "Enter" && commitF()}
      />
      <span className="small-text muted">Hz</span>
    </div>
  );
}

/**
 * Pick a tone preset or set the EQ by hand. Sliders redraw the curve while they move and report
 * the new settings when let go (`onCommit`), so one drag is one edit and one render.
 * `null` means no EQ.
 */
export default function ToneEditor({
  value,
  presets,
  disabled,
  onCommit,
  children,
}: {
  value: EqSettings | null;
  presets: TonePreset[];
  disabled: boolean;
  onCommit: (eq: EqSettings | null) => void;
  /** Measurements shown under the curve. */
  children?: React.ReactNode;
}) {
  const [draft, setDraft] = useState<EqSettings>(value ?? FLAT);
  useEffect(() => setDraft(value ?? FLAT), [value]);
  const set = (patch: Partial<EqSettings>) => {
    // the frequency field commits right after setting, before a re-render: keep the ref current
    latest.current = { ...latest.current, ...patch, preset: null };
    setDraft(latest.current);
  };
  const latest = useRef(draft);
  latest.current = draft;
  const done = () => {
    const d = latest.current;
    if (!sameEq(d, value ?? FLAT)) onCommit(isActive(d) ? d : null);
  };
  const pick = (eq: EqSettings | null) => {
    setDraft(eq ?? FLAT);
    onCommit(eq);
  };
  const cut = (key: "low_cut_hz" | "high_cut_hz", v: number) => {
    const next = { ...draft, [key]: v, preset: null };
    setDraft(next);
    onCommit(isActive(next) ? next : null);
  };
  const on = isActive(value);

  return (
    <div className="tone">
      <div className="chips" role="group" aria-label={t.tone.presets}>
        <button className={`chip${!on ? " on" : ""}`} aria-pressed={!on} disabled={disabled} onClick={() => pick(null)}>
          {t.tone.off}
        </button>
        {presets.map((p) => {
          const sel = on && value?.preset === p.id;
          return (
            <button
              key={p.id}
              className={`chip${sel ? " on" : ""}`}
              aria-pressed={sel}
              disabled={disabled}
              title={eqSummary(p.eq)}
              onClick={() => pick(p.eq)}
            >
              {p.label}
            </button>
          );
        })}
        {on && !value?.preset && <span className="chip on static">{t.tone.custom}</span>}
      </div>
      <div className="tone-body">
        <div>
          <Curve eq={draft} />
          {children}
        </div>
        <Pro>
        <div className="tone-controls">
          <div className="tone-band">
            <label htmlFor="tone-lc">{t.tone.lowCut}</label>
            <select id="tone-lc" value={draft.low_cut_hz} disabled={disabled} onChange={(e) => cut("low_cut_hz", Number(e.target.value))}>
              {withValue(LOW_CUTS, draft.low_cut_hz).map((f) => (
                <option key={f} value={f}>
                  {f ? hz(f) : t.tone.cutOff}
                </option>
              ))}
            </select>
          </div>
          <Band id="tone-low" label={t.tone.low} db={draft.low_db} f={draft.low_hz} range={LOW_HZ} disabled={disabled} onDb={(v) => set({ low_db: v })} onF={(v) => set({ low_hz: v })} onDone={done} />
          <Band id="tone-mid" label={t.tone.mid} db={draft.mid_db} f={draft.mid_hz} range={MID_HZ} disabled={disabled} onDb={(v) => set({ mid_db: v })} onF={(v) => set({ mid_hz: v })} onDone={done} />
          <Band id="tone-high" label={t.tone.high} db={draft.high_db} f={draft.high_hz} range={HIGH_HZ} disabled={disabled} onDb={(v) => set({ high_db: v })} onF={(v) => set({ high_hz: v })} onDone={done} />
          <div className="tone-band">
            <label htmlFor="tone-hc">{t.tone.highCut}</label>
            <select id="tone-hc" value={draft.high_cut_hz} disabled={disabled} onChange={(e) => cut("high_cut_hz", Number(e.target.value))}>
              {withValue(HIGH_CUTS, draft.high_cut_hz).map((f) => (
                <option key={f} value={f}>
                  {f ? hz(f) : t.tone.cutOff}
                </option>
              ))}
            </select>
          </div>
        </div>
        </Pro>
      </div>
    </div>
  );
}

/** The choices plus the current value when a preset uses one that is not in the list. */
const withValue = (list: number[], v: number) => (list.includes(v) ? list : [...list, v].sort((a, b) => a - b));
