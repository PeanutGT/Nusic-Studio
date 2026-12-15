/**
 * Read-only staff view of a MIDI track (G5). Rust lays the notes out (clefs, key signature,
 * spelling, note values, ties, rests: `score_layout`); this only draws them as SVG, on the same
 * horizontal scale as the piano roll so the two scroll together.
 */
import { forwardRef, type PointerEvent as ReactPointerEvent } from "react";
import type { StaffEvent, StaffLayout } from "./types";

/** Space between staff lines, px. */
const S = 8;
/** Height of one staff's band: room for ledger lines above and below. */
const BAND = 11 * S;
/** Bottom line of a staff within its band. */
const BOTTOM = 7 * S;
export const STAFF_GUTTER = 64;
const HW = 5; // note head half width

const ACC: Record<number, string> = { [-2]: "𝄫", [-1]: "♭", 0: "♮", 1: "♯", 2: "𝄪" };
/** Key signature positions on each clef (staff positions, 0 = bottom line). */
const SHARP_POS = { treble: [8, 5, 9, 6, 3, 7, 4], bass: [6, 3, 7, 4, 1, 5, 2] };
const FLAT_POS = { treble: [4, 7, 3, 6, 2, 5, 1], bass: [2, 5, 1, 4, 0, 3, -1] };

const y = (staff: number, pos: number) => staff * BAND + BOTTOM - (pos * S) / 2;

/** Ledger lines a head at `pos` needs. */
const ledgers = (pos: number) => {
  const out: number[] = [];
  for (let p = -2; p >= pos; p -= 2) out.push(p);
  for (let p = 10; p <= pos; p += 2) out.push(p);
  return out;
};

/** Triplet groups: consecutive triplet events until they fill whole beats. */
function tripletGroups(events: StaffEvent[]) {
  const groups: { from: number; to: number; above: boolean }[] = [];
  let cur: { from: number; to: number; ups: number; n: number } | null = null;
  for (const e of events) {
    if (!e.triplet) {
      cur = null;
      continue;
    }
    if (!cur || Math.abs(cur.to - e.start) > 1e-6) cur = { from: e.start, to: e.start, ups: 0, n: 0 };
    cur.to = e.start + e.length;
    cur.n++;
    if (e.stem_up) cur.ups++;
    if (Math.abs(cur.to - Math.round(cur.to)) < 1e-6) {
      groups.push({ from: cur.from, to: cur.to, above: cur.ups * 2 >= cur.n });
      cur = null;
    }
  }
  return groups;
}

function Rest({ e, x, staff }: { e: StaffEvent; x: number; staff: number }) {
  const v = e.whole_bar ? 1 : e.value;
  if (v === 1) return <rect x={x - 5} y={y(staff, 6)} width={10} height={S / 2} className="staff-ink" />;
  if (v === 2) return <rect x={x - 5} y={y(staff, 4) - S / 2} width={10} height={S / 2} className="staff-ink" />;
  if (v === 4)
    return <path d={`M${x - 1} ${y(staff, 7)} l4 5 l-4 4 l4 5 q-6 -2 -2 5`} className="staff-line" strokeWidth={1.8} fill="none" />;
  const flags = v === 8 ? 1 : 2;
  return (
    <g>
      <line x1={x + 3} y1={y(staff, 6)} x2={x - 1} y2={y(staff, 6 - 2 * flags - 1)} className="staff-line" strokeWidth={1.2} />
      {Array.from({ length: flags }, (_, i) => (
        <circle key={i} cx={x - 1.5 - i} cy={y(staff, 6 - 2 * i) + 1} r={1.8} className="staff-ink" />
      ))}
    </g>
  );
}

function Chord({ e, x, staff, nextX }: { e: StaffEvent; x: number; staff: number; nextX: number }) {
  const heads = e.heads;
  const lo = heads[0].pos;
  const hi = heads[heads.length - 1].pos;
  const hollow = e.value <= 2;
  const stem = e.value >= 2;
  const sx = e.stem_up ? x + HW - 0.6 : x - HW + 0.6;
  const y1 = e.stem_up ? y(staff, lo) : y(staff, hi);
  const y2 = e.stem_up ? y(staff, hi) - 3.5 * S : y(staff, lo) + 3.5 * S;
  const flags = e.value === 8 ? 1 : e.value >= 16 ? 2 : 0;
  // heads a second apart sit on the other side of the stem
  const side = heads.map((h, i) => (i > 0 && h.pos - heads[i - 1].pos === 1 ? 1 : 0));
  return (
    <g>
      {[...new Set(heads.flatMap((h) => ledgers(h.pos)))].map((p) => (
        <line key={`l${p}`} x1={x - HW - 3} x2={x + HW + 3} y1={y(staff, p)} y2={y(staff, p)} className="staff-line" />
      ))}
      {heads.map((h, i) => {
        const hx = x + (side[i] ? (e.stem_up ? 2 * HW - 1 : -2 * HW + 1) : 0);
        const hy = y(staff, h.pos);
        return (
          <g key={i}>
            <ellipse cx={hx} cy={hy} rx={HW} ry={S / 2 - 0.4} transform={`rotate(-20 ${hx} ${hy})`} className={hollow ? "staff-hollow" : "staff-ink"} />
            {h.acc != null && (
              <text x={x - HW - 2} y={hy + 4} textAnchor="end" className="staff-acc">
                {ACC[h.acc]}
              </text>
            )}
            {Array.from({ length: e.dots }, (_, d) => (
              <circle key={d} cx={hx + HW + 3 + d * 4} cy={hy - (h.pos % 2 === 0 ? S / 2 : 0)} r={1.3} className="staff-ink" />
            ))}
            {h.tie && (
              <path
                d={`M${hx + HW} ${hy + (e.stem_up ? 3 : -3)} Q${(hx + nextX) / 2} ${hy + (e.stem_up ? 9 : -9)} ${nextX - HW} ${hy + (e.stem_up ? 3 : -3)}`}
                className="staff-line"
                fill="none"
              />
            )}
          </g>
        );
      })}
      {stem && <line x1={sx} x2={sx} y1={y1} y2={y2} className="staff-line" strokeWidth={1.1} />}
      {Array.from({ length: flags }, (_, i) => {
        const fy = y2 + (e.stem_up ? i * 5 : -i * 5);
        return <path key={i} d={`M${sx} ${fy} q6 ${e.stem_up ? 5 : -5} 5 ${e.stem_up ? 11 : -11}`} className="staff-line" fill="none" strokeWidth={1.4} />;
      })}
    </g>
  );
}

const Staff = forwardRef<
  HTMLDivElement,
  {
    layout: StaffLayout | null;
    ppb: number;
    beats: number;
    bar: number;
    playBeat: number;
    cursor: number | null;
    onPick?: (beat: number) => void;
  }
>(function Staff({ layout, ppb, beats, bar, playBeat, cursor, onPick }, ref) {
  const staves = layout?.staves.length ? layout.staves : [{ clef: "treble" as const, events: [] }];
  const h = staves.length * BAND;
  const w = beats * ppb;
  const fifths = layout?.fifths ?? 0;
  const xOf = (beat: number) => beat * ppb + HW + 3;
  const pick = (e: ReactPointerEvent<SVGSVGElement>) => {
    if (!onPick) return;
    const r = e.currentTarget.getBoundingClientRect();
    onPick(Math.max(0, (e.clientX - r.left) / ppb));
  };
  return (
    <div className="staff-view" ref={ref}>
      <svg className="staff-gutter" width={STAFF_GUTTER} height={h} aria-hidden>
        {staves.map((s, si) => (
          <g key={si}>
            {[0, 2, 4, 6, 8].map((p) => (
              <line key={p} x1={0} x2={STAFF_GUTTER} y1={y(si, p)} y2={y(si, p)} className="staff-line" />
            ))}
            <text x={3} y={s.clef === "treble" ? y(si, 2) + 9 : y(si, 6) + 10} className={`staff-clef ${s.clef}`}>
              {s.clef === "treble" ? "𝄞" : "𝄢"}
            </text>
            {Array.from({ length: Math.abs(fifths) }, (_, i) => (
              <text key={i} x={22 + i * 5.5} y={y(si, (fifths > 0 ? SHARP_POS : FLAT_POS)[s.clef][i]) + 4} className="staff-acc">
                {fifths > 0 ? "♯" : "♭"}
              </text>
            ))}
          </g>
        ))}
      </svg>
      <svg className={`staff-area${onPick ? " pick" : ""}`} width={w} height={h} onPointerDown={pick} role="img" aria-label={layout?.key ?? ""}>
        {staves.map((s, si) => (
          <g key={si}>
            {[0, 2, 4, 6, 8].map((p) => (
              <line key={p} x1={0} x2={w} y1={y(si, p)} y2={y(si, p)} className="staff-line" />
            ))}
            {s.events.map((e, i) => {
              const x = e.whole_bar ? (e.start + e.length / 2) * ppb : xOf(e.start);
              return e.rest ? <Rest key={i} e={e} x={x} staff={si} /> : <Chord key={i} e={e} x={x} staff={si} nextX={xOf(e.start + e.length)} />;
            })}
            {tripletGroups(s.events).map((g, i) => {
              const ty = g.above ? y(si, 13) : y(si, -5);
              return (
                <g key={`t${i}`}>
                  <path d={`M${xOf(g.from) - 3} ${ty + (g.above ? 3 : -3)} V${ty} H${xOf(g.to) - 6} V${ty + (g.above ? 3 : -3)}`} className="staff-line" fill="none" />
                  <text x={(xOf(g.from) + xOf(g.to)) / 2 - 4} y={ty + 3} textAnchor="middle" className="staff-tuplet">
                    3
                  </text>
                </g>
              );
            })}
          </g>
        ))}
        {Array.from({ length: Math.floor(beats / bar) + 1 }, (_, b) => (
          <line key={`b${b}`} x1={b * bar * ppb} x2={b * bar * ppb} y1={y(0, 8)} y2={y(staves.length - 1, 0)} className="staff-line" />
        ))}
        {playBeat >= 0 && <line x1={playBeat * ppb} x2={playBeat * ppb} y1={0} y2={h} className="staff-playhead" />}
        {cursor != null && <rect x={cursor * ppb - 1} y={0} width={3} height={h} className="staff-cursor" />}
      </svg>
    </div>
  );
});

export default Staff;
