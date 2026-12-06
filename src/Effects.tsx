/** Built-in effects (milestone E6c): compressor, delay and reverb, set per take or per mixer track. */
import { useEffect, useRef, useState } from "react";
import { t } from "./i18n";
import type { Compressor, Delay, Effects, Reverb } from "./types";

const COMP_DEFAULT: Compressor = { threshold_db: -18, ratio: 2, attack_ms: 20, release_ms: 200, knee_db: 6, makeup_db: 2 };
const DELAY_DEFAULT: Delay = { time_ms: 375, feedback: 0.35, mix: 0.25, ping_pong: false, high_cut_hz: 6000 };
const REVERB_DEFAULT: Reverb = { size: 0.5, damping: 0.5, mix: 0.2, predelay_ms: 10, width: 1 };

const COMP_PRESETS: { id: keyof typeof t.fx.compPresets; v: Compressor }[] = [
  { id: "gentle", v: COMP_DEFAULT },
  { id: "vocal", v: { threshold_db: -20, ratio: 3, attack_ms: 5, release_ms: 120, knee_db: 6, makeup_db: 4 } },
  { id: "drums", v: { threshold_db: -16, ratio: 4, attack_ms: 2, release_ms: 80, knee_db: 3, makeup_db: 3 } },
  { id: "peaks", v: { threshold_db: -10, ratio: 8, attack_ms: 1, release_ms: 60, knee_db: 2, makeup_db: 0 } },
];
const REVERB_PRESETS: { id: keyof typeof t.fx.reverbPresets; v: Reverb }[] = [
  { id: "room", v: { size: 0.3, damping: 0.6, mix: 0.18, predelay_ms: 5, width: 1 } },
  { id: "hall", v: { size: 0.85, damping: 0.4, mix: 0.25, predelay_ms: 25, width: 1 } },
  { id: "plate", v: { size: 0.6, damping: 0.2, mix: 0.22, predelay_ms: 10, width: 1 } },
  { id: "ambience", v: { size: 0.15, damping: 0.7, mix: 0.12, predelay_ms: 0, width: 0.8 } },
];
/** Delay times as note values: beats at the given tempo. */
const NOTES: { id: keyof typeof t.fx.notes; beats: number }[] = [
  { id: "quarter", beats: 1 },
  { id: "dotted8", beats: 0.75 },
  { id: "eighth", beats: 0.5 },
  { id: "sixteenth", beats: 0.25 },
];

const round = (x: number, d = 2) => Math.round(x * 10 ** d) / 10 ** d;

export const fxActive = (f: Effects | null | undefined) => !!f && !!(f.compressor || f.delay || f.reverb);

/** Short description, e.g. for the edit list: which effects are on. */
export function fxSummary(f: Effects): string {
  const parts: string[] = [];
  if (f.compressor) parts.push(t.fx.sumComp(f.compressor.ratio, f.compressor.threshold_db));
  if (f.delay) parts.push(t.fx.sumDelay(f.delay.time_ms));
  if (f.reverb) parts.push(t.fx.sumReverb(Math.round(f.reverb.mix * 100)));
  return parts.join("、");
}

/** A slider that redraws while it moves and reports when let go (one drag = one render). */
function Param({
  id,
  label,
  value,
  min,
  max,
  step,
  text,
  disabled,
  onChange,
  onDone,
}: {
  id: string;
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  text: string;
  disabled: boolean;
  onChange: (v: number) => void;
  onDone: () => void;
}) {
  const timer = useRef<number>(0);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  return (
    <div className="tone-band fx-param">
      <label htmlFor={id}>{label}</label>
      <input
        id={id}
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={disabled}
        onChange={(e) => onChange(Number(e.target.value))}
        onPointerUp={onDone}
        onKeyUp={() => {
          window.clearTimeout(timer.current);
          timer.current = window.setTimeout(onDone, 400);
        }}
      />
      <span className="mono small-text tone-db">{text}</span>
    </div>
  );
}

/**
 * Turn each effect on or off, pick a preset or set it by hand. `null` means no effects.
 * `bpm` (the mix's tempo or the detected one) offers delay times as note values.
 */
export default function EffectsEditor({
  value,
  bpm,
  disabled,
  idPrefix,
  onCommit,
}: {
  value: Effects | null;
  bpm: number | null;
  disabled: boolean;
  idPrefix: string;
  onCommit: (fx: Effects | null) => void;
}) {
  const [draft, setDraft] = useState<Effects>(value ?? {});
  useEffect(() => setDraft(value ?? {}), [value]);
  const latest = useRef(draft);
  latest.current = draft;
  const emit = (f: Effects) => onCommit(fxActive(f) ? f : null);
  const done = () => emit(latest.current);
  const setNow = (f: Effects) => {
    setDraft(f);
    emit(f);
  };
  const c = draft.compressor;
  const d = draft.delay;
  const r = draft.reverb;
  const patch = <K extends keyof Effects>(k: K, p: Partial<NonNullable<Effects[K]>>) => {
    latest.current = { ...latest.current, [k]: { ...latest.current[k], ...p } };
    setDraft(latest.current);
  };
  const id = (s: string) => `${idPrefix}-${s}`;
  const beatMs = bpm ? 60000 / bpm : 500;

  return (
    <div className="fx">
      <section className="fx-unit">
        <label className="check fx-head">
          <input type="checkbox" checked={!!c} disabled={disabled} onChange={(e) => setNow({ ...draft, compressor: e.target.checked ? COMP_DEFAULT : undefined })} />
          <strong>{t.fx.compressor}</strong>
        </label>
        {c && (
          <>
            <div className="chips">
              {COMP_PRESETS.map((p) => (
                <button key={p.id} className="chip" disabled={disabled} onClick={() => setNow({ ...draft, compressor: p.v })}>
                  {t.fx.compPresets[p.id]}
                </button>
              ))}
            </div>
            <Param id={id("thr")} label={t.fx.threshold} value={c.threshold_db} min={-60} max={0} step={0.5} text={`${c.threshold_db.toFixed(1)} dB`} disabled={disabled} onChange={(v) => patch("compressor", { threshold_db: v })} onDone={done} />
            <Param id={id("ratio")} label={t.fx.ratio} value={c.ratio} min={1} max={20} step={0.5} text={`${c.ratio.toFixed(1)}:1`} disabled={disabled} onChange={(v) => patch("compressor", { ratio: v })} onDone={done} />
            <Param id={id("att")} label={t.fx.attack} value={c.attack_ms} min={0.5} max={200} step={0.5} text={`${c.attack_ms.toFixed(1)} ms`} disabled={disabled} onChange={(v) => patch("compressor", { attack_ms: v })} onDone={done} />
            <Param id={id("rel")} label={t.fx.release} value={c.release_ms} min={10} max={2000} step={10} text={`${Math.round(c.release_ms)} ms`} disabled={disabled} onChange={(v) => patch("compressor", { release_ms: v })} onDone={done} />
            <Param id={id("mk")} label={t.fx.makeup} value={c.makeup_db} min={0} max={24} step={0.5} text={`+${c.makeup_db.toFixed(1)} dB`} disabled={disabled} onChange={(v) => patch("compressor", { makeup_db: v })} onDone={done} />
          </>
        )}
      </section>

      <section className="fx-unit">
        <label className="check fx-head">
          <input type="checkbox" checked={!!d} disabled={disabled} onChange={(e) => setNow({ ...draft, delay: e.target.checked ? { ...DELAY_DEFAULT, time_ms: round(beatMs * 0.75, 1) } : undefined })} />
          <strong>{t.fx.delay}</strong>
        </label>
        {d && (
          <>
            <div className="chips">
              {NOTES.map((n) => (
                <button key={n.id} className="chip" disabled={disabled} title={bpm ? t.fx.atBpm(round(bpm, 1)) : t.fx.noBpm} onClick={() => setNow({ ...draft, delay: { ...d, time_ms: round(beatMs * n.beats, 1) } })}>
                  {t.fx.notes[n.id]}
                </button>
              ))}
              <button className="chip" disabled={disabled} onClick={() => setNow({ ...draft, delay: { ...d, time_ms: 110, feedback: 0.1, mix: 0.2 } })}>
                {t.fx.slapback}
              </button>
            </div>
            <Param id={id("time")} label={t.fx.time} value={d.time_ms} min={1} max={2000} step={1} text={`${Math.round(d.time_ms)} ms`} disabled={disabled} onChange={(v) => patch("delay", { time_ms: v })} onDone={done} />
            <Param id={id("fb")} label={t.fx.feedback} value={d.feedback} min={0} max={0.9} step={0.01} text={`${Math.round(d.feedback * 100)}%`} disabled={disabled} onChange={(v) => patch("delay", { feedback: v })} onDone={done} />
            <Param id={id("dmix")} label={t.fx.level} value={d.mix} min={0} max={1} step={0.01} text={`${Math.round(d.mix * 100)}%`} disabled={disabled} onChange={(v) => patch("delay", { mix: v })} onDone={done} />
            <Param id={id("dhc")} label={t.fx.highCut} value={d.high_cut_hz || 20000} min={200} max={20000} step={100} text={d.high_cut_hz ? `${(d.high_cut_hz / 1000).toFixed(1)} kHz` : t.fx.off} disabled={disabled} onChange={(v) => patch("delay", { high_cut_hz: v >= 20000 ? 0 : v })} onDone={done} />
            <label className="check small-text">
              <input type="checkbox" checked={d.ping_pong} disabled={disabled} onChange={(e) => setNow({ ...draft, delay: { ...d, ping_pong: e.target.checked } })} />
              {t.fx.pingPong}
            </label>
          </>
        )}
      </section>

      <section className="fx-unit">
        <label className="check fx-head">
          <input type="checkbox" checked={!!r} disabled={disabled} onChange={(e) => setNow({ ...draft, reverb: e.target.checked ? REVERB_DEFAULT : undefined })} />
          <strong>{t.fx.reverb}</strong>
        </label>
        {r && (
          <>
            <div className="chips">
              {REVERB_PRESETS.map((p) => (
                <button key={p.id} className="chip" disabled={disabled} onClick={() => setNow({ ...draft, reverb: p.v })}>
                  {t.fx.reverbPresets[p.id]}
                </button>
              ))}
            </div>
            <Param id={id("size")} label={t.fx.size} value={r.size} min={0} max={1} step={0.01} text={`${Math.round(r.size * 100)}%`} disabled={disabled} onChange={(v) => patch("reverb", { size: v })} onDone={done} />
            <Param id={id("damp")} label={t.fx.damping} value={r.damping} min={0} max={1} step={0.01} text={`${Math.round(r.damping * 100)}%`} disabled={disabled} onChange={(v) => patch("reverb", { damping: v })} onDone={done} />
            <Param id={id("rmix")} label={t.fx.level} value={r.mix} min={0} max={1} step={0.01} text={`${Math.round(r.mix * 100)}%`} disabled={disabled} onChange={(v) => patch("reverb", { mix: v })} onDone={done} />
            <Param id={id("pre")} label={t.fx.predelay} value={r.predelay_ms} min={0} max={200} step={1} text={`${Math.round(r.predelay_ms)} ms`} disabled={disabled} onChange={(v) => patch("reverb", { predelay_ms: v })} onDone={done} />
            <Param id={id("width")} label={t.fx.width} value={r.width} min={0} max={1} step={0.01} text={`${Math.round(r.width * 100)}%`} disabled={disabled} onChange={(v) => patch("reverb", { width: v })} onDone={done} />
          </>
        )}
      </section>
    </div>
  );
}
