import { useEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { fmtTime } from "./editText";
import { t } from "./i18n";
import type { AutoPoint } from "./types";

/** Points may go from -60 to +12 dB (Rust `automation::DB_RANGE`); the lane shows +6 .. -60. */
export const AUTO_TOP = 6;
export const AUTO_BOTTOM = -60;
/** The lower 15 % of the lane covers -30 .. -60 dB, so most of the height is the useful range. */
const KNEE_DB = -30;
const KNEE_Y = 0.85;
const HIT_PX = 7;

export function dbToY(db: number, h: number): number {
  const d = Math.min(AUTO_TOP, Math.max(AUTO_BOTTOM, db));
  const f = d >= KNEE_DB ? ((AUTO_TOP - d) / (AUTO_TOP - KNEE_DB)) * KNEE_Y : KNEE_Y + ((KNEE_DB - d) / (KNEE_DB - AUTO_BOTTOM)) * (1 - KNEE_Y);
  return f * h;
}

export function yToDb(y: number, h: number): number {
  const f = Math.min(1, Math.max(0, y / (h || 1)));
  const db = f <= KNEE_Y ? AUTO_TOP - (f / KNEE_Y) * (AUTO_TOP - KNEE_DB) : KNEE_DB - ((f - KNEE_Y) / (1 - KNEE_Y)) * (KNEE_DB - AUTO_BOTTOM);
  // 0.5 dB steps, and a little pull towards 0 dB so the unity line is easy to hit
  const r = Math.round(db * 2) / 2;
  return Math.abs(r) < 0.75 ? 0 : r;
}

/** Envelope value at `s` seconds (same rule as Rust `automation::db_at`). */
export function dbAt(points: AutoPoint[], s: number): number {
  if (!points.length) return 0;
  if (s < points[0].t) return points[0].db;
  for (let i = 0; i + 1 < points.length; i++) {
    const a = points[i];
    const b = points[i + 1];
    if (s < b.t) return b.t - a.t <= 0 ? b.db : a.db + ((b.db - a.db) * (s - a.t)) / (b.t - a.t);
  }
  return points[points.length - 1].db;
}

/** Move automation points to follow a cut of `[start, end)`: later points shift left, points inside collapse onto the cut. */
export function cutPoints(points: AutoPoint[], start: number, end: number): AutoPoint[] {
  const len = end - start;
  const out: AutoPoint[] = [];
  for (const p of points) {
    if (p.t < start) out.push(p);
    else if (p.t >= end) out.push({ t: +(p.t - len).toFixed(3), db: p.db });
  }
  // keep the levels on both sides of the cut: a step at the cut point
  const before = dbAt(points, start);
  const after = dbAt(points, end);
  if (points.length && (before !== after || points.some((p) => p.t >= start && p.t < end))) {
    const i = out.findIndex((p) => p.t >= start);
    const step = before === after ? [{ t: +start.toFixed(3), db: before }] : [{ t: +start.toFixed(3), db: before }, { t: +start.toFixed(3), db: after }];
    out.splice(i < 0 ? out.length : i, 0, ...step);
  }
  return out;
}

const fmtDb = (db: number) => (db <= AUTO_BOTTOM ? "−∞ dB" : `${db > 0 ? "+" : db < 0 ? "−" : ""}${Math.abs(db).toFixed(1)} dB`);

/**
 * A volume-automation lane laid over a waveform or a mixer track. `length` is the number of
 * seconds the lane's full width stands for. While editable, a click adds a point, dragging moves
 * one, a double-click (or right-click) removes it; `onCommit` gets the points when the mouse is let go.
 */
export default function AutomationLane({
  points,
  length,
  editable,
  onCommit,
  label,
}: {
  points: AutoPoint[];
  length: number;
  editable: boolean;
  onCommit: (points: AutoPoint[]) => void;
  label: string;
}) {
  const box = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ w: 0, h: 0 });
  const [draft, setDraft] = useState<AutoPoint[] | null>(null);
  const drag = useRef<{ i: number } | null>(null);
  const [hover, setHover] = useState<number | null>(null);

  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const ro = new ResizeObserver(() => setSize({ w: el.clientWidth, h: el.clientHeight }));
    ro.observe(el);
    return () => ro.disconnect();
  }, []);

  const pts = draft ?? points;
  const { w, h } = size;
  const len = length > 0 ? length : 1;
  const x = (s: number) => (s / len) * w;
  const y = (db: number) => dbToY(db, h);

  const local = (e: ReactPointerEvent) => {
    const r = box.current!.getBoundingClientRect();
    return { s: (Math.min(Math.max(0, e.clientX - r.left), r.width) / (r.width || 1)) * len, py: e.clientY - r.top, px: e.clientX - r.left };
  };
  const hit = (px: number, py: number) => pts.findIndex((p) => Math.hypot(x(p.t) - px, y(p.db) - py) <= HIT_PX);

  const onDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (!editable || e.button !== 0) return;
    e.stopPropagation();
    e.preventDefault();
    e.currentTarget.setPointerCapture(e.pointerId);
    const { s, py, px } = local(e);
    let i = hit(px, py);
    let next = [...pts];
    if (i < 0) {
      const p = { t: +s.toFixed(3), db: yToDb(py, h) };
      i = next.findIndex((q) => q.t > p.t);
      if (i < 0) i = next.length;
      next.splice(i, 0, p);
    }
    drag.current = { i };
    setDraft(next);
  };
  const onMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const { s, py, px } = local(e);
    const d = drag.current;
    if (!d) {
      if (editable) setHover(hit(px, py) >= 0 ? hit(px, py) : null);
      return;
    }
    setDraft((cur) => {
      if (!cur) return cur;
      const lo = d.i > 0 ? cur[d.i - 1].t : 0;
      const hi = d.i + 1 < cur.length ? cur[d.i + 1].t : len;
      const next = [...cur];
      next[d.i] = { t: +Math.min(hi, Math.max(lo, s)).toFixed(3), db: yToDb(py, h) };
      return next;
    });
  };
  const finish = () => {
    if (!drag.current) return;
    drag.current = null;
    if (draft) onCommit(draft);
    setDraft(null);
  };
  const remove = (e: React.MouseEvent<HTMLDivElement>) => {
    if (!editable) return;
    const r = box.current!.getBoundingClientRect();
    const i = hit(e.clientX - r.left, e.clientY - r.top);
    if (i < 0) return;
    e.preventDefault();
    e.stopPropagation();
    onCommit(pts.filter((_, n) => n !== i));
  };

  const line =
    w && h
      ? pts.length
        ? [`M0,${y(pts[0].db)}`, ...pts.map((p) => `L${x(p.t)},${y(p.db)}`), `L${w},${y(pts[pts.length - 1].db)}`].join(" ")
        : `M0,${y(0)} L${w},${y(0)}`
      : "";
  const shown = drag.current ? drag.current.i : hover;
  const tip = shown != null && pts[shown] ? pts[shown] : null;

  return (
    <div
      ref={box}
      className={`auto-lane${editable ? " edit" : ""}`}
      role={editable ? "application" : "img"}
      aria-label={label}
      onPointerDown={onDown}
      onPointerMove={onMove}
      onPointerUp={finish}
      onPointerCancel={() => ((drag.current = null), setDraft(null))}
      onPointerLeave={() => setHover(null)}
      onDoubleClick={remove}
      onContextMenu={remove}
    >
      {w > 0 && h > 0 && (
        <svg width={w} height={h} aria-hidden="true">
          {editable && <line className="unity" x1={0} x2={w} y1={y(0)} y2={y(0)} />}
          <path d={line} />
          {editable &&
            pts.map((p, i) => <circle key={i} className={i === shown ? "on" : ""} cx={x(p.t)} cy={y(p.db)} r={i === shown ? 5 : 3.5} />)}
        </svg>
      )}
      {editable && tip && (
        <span className="auto-tip small-text mono" style={{ left: Math.min(Math.max(0, x(tip.t) + 8), Math.max(0, w - 110)), top: Math.max(0, y(tip.db) - 22) }}>
          {fmtDb(tip.db)} · {fmtTime(tip.t)}
        </span>
      )}
      {editable && !pts.length && <span className="auto-empty muted small-text">{t.automation.empty}</span>}
    </div>
  );
}
