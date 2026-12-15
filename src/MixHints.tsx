// H4: mix measurements and one-click suggestions. The numbers and the rules come from Rust
// (`studio/mixhints.rs`, command `mix_measure`); applying a suggestion hands its edit (a track EQ
// or track volumes) to the mixer, which makes it an ordinary undoable change.
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { t } from "./i18n";
import Issues from "./Issues";
import { Explain, Pro } from "./mode";
import { errorText, type HintEdit, type HintSuggestion, type HintTarget, type Mix, type MixMeasure, type TonePreset } from "./types";

const h = t.hints;

/** Text of what a suggestion measured. */
function measuredText(s: HintSuggestion, name: (i: number) => string, me: MixMeasure): string {
  if (s.code === "band_overlap" && s.overlap) {
    const b = me.bands[s.overlap.band];
    return h.overlap(name(s.overlap.a), name(s.overlap.b), h.band(b.lo, b.hi), s.overlap, s.threshold);
  }
  if (s.target.kind === "relative") return (s.code === "track_quiet" ? h.quiet : h.loud)(name(s.target.track), s.value, s.threshold);
  return h.sumPeak(s.value, s.threshold);
}

/** Text of the edit a suggestion makes and which way its number should move. */
function actionText(s: HintSuggestion, name: (i: number) => string, tones: TonePreset[]): string {
  if (s.cut) {
    const preset = s.cut.preset ? (tones.find((p) => p.id === s.cut!.preset)?.label ?? s.cut.preset) : null;
    return `${h.cut[s.cut.stage](name(s.cut.track), s.cut.hz, s.cut.db, preset)}（${h.gapUp}）`;
  }
  if (s.edit.kind !== "gain") return "";
  const c = s.edit.changes;
  if (s.code === "sum_peak") return `${h.gainAll(c.length, c[0].to_db - c[0].from_db)}（${h.tpDown}）`;
  return `${h.gain(name(c[0].track), c[0].from_db, c[0].to_db)}（${s.expect === "up" ? h.relUp : h.relDown}）`;
}

const unit = (target: HintTarget) => (target.kind === "gap" ? "dB" : target.kind === "relative" ? "LU" : "dBTP");

export default function MixHints({ mix, tones, onApply }: { mix: Mix; tones: TonePreset[]; onApply: (edit: HintEdit) => void }) {
  const [res, setRes] = useState<{ key: string; me: MixMeasure } | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  /** The suggestion just applied: its value before and, once re-measured, after. */
  const [followed, setFollowed] = useState<{ s: HintSuggestion; after: number | null | undefined } | null>(null);
  const pending = useRef<HintSuggestion | null>(null);
  const req = useRef(0);
  const key = JSON.stringify(mix);
  const name = (i: number) => mix.tracks[i]?.name || t.mix.defaultTrack(i + 1);

  const run = async (follow: HintSuggestion | null) => {
    const n = ++req.current;
    setBusy(true);
    setErr("");
    try {
      const me = await invoke<MixMeasure>("mix_measure", { mix, follow: follow?.target ?? null });
      if (n !== req.current) return;
      setRes({ key, me });
      setFollowed(follow ? { s: follow, after: me.followed } : null);
    } catch (e) {
      if (n === req.current) setErr(errorText(e));
    } finally {
      if (n === req.current) setBusy(false);
    }
  };
  // After applying, measure the changed mix once it arrives and follow the suggestion's number.
  useEffect(() => {
    const s = pending.current;
    if (s && res && key !== res.key) {
      pending.current = null;
      void run(s);
    }
  }, [key]); // eslint-disable-line react-hooks/exhaustive-deps
  // A different mix: drop the old numbers.
  useEffect(() => {
    setRes(null);
    setFollowed(null);
  }, [mix.id]);

  const apply = (s: HintSuggestion) => {
    pending.current = s;
    onApply(s.edit);
  };

  const me = res?.me ?? null;
  const stale = !!res && res.key !== key;
  const ex = me?.export;
  return (
    <div className="master hints">
      <h4>{h.title}</h4>
      <Explain text={t.uiMode.explain.hints} />
      <div className="row">
        <button onClick={() => run(null)} disabled={busy}>
          {res ? h.remeasure : h.measure}
        </button>
        {busy && <span className="muted small-text">{h.measuring}</span>}
      </div>
      {err && <p className="error small-text">{err}</p>}
      {followed && followed.after !== undefined && (
        <p className="small-text note">
          {followed.after == null
            ? h.afterGone
            : h.after(followed.s.value, followed.after, unit(followed.s.target), followed.s.expect === "up" ? followed.after > followed.s.value : followed.after < followed.s.value)}
        </p>
      )}
      {me && (
        <>
          {stale && <p className="muted small-text">{h.stale}</p>}
          <h5>{h.suggestionsTitle}</h5>
          {me.suggestions.length === 0 && <p className="muted small-text">{h.none}</p>}
          <ul className="hint-list">
            {me.suggestions.map((s, i) => (
              <li key={i} className="small-text">
                <div>{measuredText(s, name, me)}</div>
                <div className="row">
                  <span className="muted">{actionText(s, name, tones)}</span>
                  <button disabled={stale || busy} onClick={() => apply(s)}>
                    {h.apply}
                  </button>
                </div>
              </li>
            ))}
          </ul>
          {ex && (
            <>
              <h5>{h.exportTitle(ex.mastered)}</h5>
              <p className="small-text">{h.exportLine(ex.measure.lufs, ex.target_lufs, ex.measure.true_peak_db, ex.ceiling_db, ex.measure.lra)}</p>
              {ex.stats?.style === "punch" && <p className="muted small-text">{t.master.dynamics(ex.stats.compression_db, ex.stats.limiting_db)}</p>}
              <p className="small-text">
                {h.qc}：<Issues issues={ex.measure.issues} />
              </p>
            </>
          )}
          <Pro>
            <details>
              <summary>{h.tracksTitle}</summary>
              <div className="table-wrap">
                <table className="plain small-text">
                  <thead>
                    <tr>
                      <th>{h.colTrack}</th>
                      <th>{h.colLufs}</th>
                      <th>{h.colShort}</th>
                      <th>{h.colPeak}</th>
                      <th>{h.colRel}</th>
                      {me.bands.map((b) => (
                        <th key={b.id}>{h.band(b.lo, b.hi)}</th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {me.tracks.map((tr) => (
                      <tr key={tr.track}>
                        <td>{name(tr.track)}</td>
                        <td className="right">{h.cell(tr.lufs, null)}</td>
                        <td className="right">{h.cell(tr.short_term_max, null)}</td>
                        <td className="right">{h.cell(tr.peak_db, null)}</td>
                        <td className="right">{h.cell(tr.relative_lu, null)}</td>
                        {tr.bands_db.map((db, b) => (
                          <td key={b} className="right">
                            {h.cell(db, tr.bands_pct[b])}
                          </td>
                        ))}
                      </tr>
                    ))}
                    <tr>
                      <td>{h.sumRow}</td>
                      <td className="right">{h.cell(me.sum.lufs, null)}</td>
                      <td className="right">{h.cell(me.sum.short_term_max, null)}</td>
                      <td className="right">{h.cell(me.sum.peak_db, null)}</td>
                      <td />
                      {me.sum.bands_db.map((db, b) => (
                        <td key={b} className="right">
                          {h.cell(db, null)}
                        </td>
                      ))}
                    </tr>
                  </tbody>
                </table>
              </div>
            </details>
            <details>
              <summary>{h.overlapsTitle}</summary>
              {me.overlaps.some((o) => o.flagged) ? (
                <div className="table-wrap">
                  <table className="plain small-text">
                    <thead>
                      <tr>
                        <th>{h.colBand}</th>
                        <th>{h.colPair}</th>
                        <th>{h.colLevels}</th>
                        <th>{h.colShares}</th>
                        <th>{h.colTime}</th>
                        <th>{h.colGap}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {me.overlaps
                        .filter((o) => o.flagged)
                        .map((o, i) => (
                          <tr key={i}>
                            <td>{h.band(me.bands[o.band].lo, me.bands[o.band].hi)}</td>
                            <td>{`${name(o.a)}／${name(o.b)}`}</td>
                            <td className="right">{`${o.a_db.toFixed(1)}／${o.b_db.toFixed(1)}`}</td>
                            <td className="right">{`${o.a_pct.toFixed(0)}%／${o.b_pct.toFixed(0)}%`}</td>
                            <td className="right">{`${o.time_pct.toFixed(0)}%`}</td>
                            <td className="right">{o.gap_db.toFixed(1)}</td>
                          </tr>
                        ))}
                    </tbody>
                  </table>
                </div>
              ) : (
                <p className="muted small-text">{h.noOverlaps}</p>
              )}
            </details>
            <p className="muted small-text">{h.defs(me.rules)}</p>
          </Pro>
        </>
      )}
    </div>
  );
}
