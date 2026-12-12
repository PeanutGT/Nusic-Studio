import { invoke } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";
import { GM_PROGRAMS } from "./gm";
import { t } from "./i18n";
import { Pro, useMode } from "./mode";
import { errorText, type Mix, type PerformMeasures, type PerformPending } from "./types";

/** Rust `mix::MAX_TRACKS` and `perform::MAX_VERSIONS`. */
const MAX_TRACKS = 8;
const MAX_VERSIONS = 3;
const STRENGTHS = [0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9];
const DEFAULT_STRENGTHS = [0.3, 0.5, 0.7];

const fmt = (x: number | null | undefined, d = 2) => (x == null ? "—" : x.toFixed(d));

/**
 * Score → AI performance (G1): render a MIDI track with its SoundFont and queue an ACE-Step cover
 * per chosen strength. The mixer turns each finished job into a new track at 0 s.
 */
export default function Perform({
  mix,
  track,
  rev,
  onQueued,
}: {
  mix: Mix;
  track: number;
  /** Bumped when performances were placed, to reload the measurements. */
  rev: number;
  onQueued: (p: PerformPending[]) => void;
}) {
  const part = mix.tracks[track]?.midi;
  const suggested = part ? (part.drums ? "drum kit, live drums" : `${GM_PROGRAMS[part.program] ?? "piano"}, solo`) : "";
  const [caption, setCaption] = useState("");
  const [chosen, setPicked] = useState<number[]>(DEFAULT_STRENGTHS);
  // H1: beginner mode hides the strengths; a new job then plays the three default strengths.
  const { pro } = useMode();
  const picked = pro ? chosen : DEFAULT_STRENGTHS;
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const [err, setErr] = useState("");
  const [results, setResults] = useState<[number, PerformMeasures][]>([]);

  const pending = mix.pending ?? [];
  const room = MAX_TRACKS - mix.tracks.length - pending.length;
  const can = !busy && !!part && part.notes.length > 0 && picked.length > 0 && picked.length <= room;

  const tracksKey = mix.tracks.map((x) => x.clips[0]?.take ?? "").join("|");
  useEffect(() => {
    let live = true;
    invoke<[number, PerformMeasures][]>("perform_results", { mix })
      .then((r) => live && setResults(r))
      .catch(() => live && setResults([]));
    return () => {
      live = false;
    };
  }, [tracksKey, rev]); // eslint-disable-line react-hooks/exhaustive-deps

  const toggle = (s: number) =>
    setPicked((p) => (p.includes(s) ? p.filter((x) => x !== s) : p.length < MAX_VERSIONS ? [...p, s].sort((a, b) => a - b) : p));

  const submit = async () => {
    setBusy(true);
    setErr("");
    setNote("");
    try {
      const p = await invoke<PerformPending[]>("enqueue_perform", {
        input: { mix, track, caption: caption.trim() || suggested, strengths: picked },
      });
      onQueued(p);
      setNote(t.perform.queued(p.length));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="ai-edit perform">
      <h4>{t.perform.title}</h4>
      <label className="field col">
        <span className="small-text">{t.perform.caption}</span>
        <textarea rows={2} maxLength={1000} placeholder={suggested} value={caption} onChange={(e) => setCaption(e.target.value)} />
        <span className="muted small-text">{t.perform.captionHint}</span>
      </label>
      <Pro>
      <div className="field col">
        <span className="small-text">{t.perform.strengths}</span>
        <div className="chips" role="group" aria-label={t.perform.strengths}>
          {STRENGTHS.map((s) => (
            <button key={s} className={`chip mono${picked.includes(s) ? " on" : ""}`} aria-pressed={picked.includes(s)} onClick={() => toggle(s)}>
              {s.toFixed(1)}
            </button>
          ))}
        </div>
        <span className="muted small-text">{t.perform.strengthHint}</span>
      </div>
      </Pro>
      <div className="row tools">
        <button className="primary" disabled={!can} onClick={submit}>
          {pro ? t.perform.submit(picked.length) : t.uiMode.buttons.perform(picked.length)}
        </button>
        <span className={`small-text${picked.length > room ? " error" : " muted"}`}>{t.perform.room(Math.max(0, room))}</span>
      </div>
      {note && <p className="small-text">{note}</p>}
      {err && <p className="error small-text">{err}</p>}
      {pending.length > 0 && (
        <ul className="small-text">
          {pending.map((p) => (
            <li key={p.job}>
              {t.perform.pending}：{p.name}
            </li>
          ))}
        </ul>
      )}
      {results.length > 0 && (
        <>
          <p className="small-text">{t.perform.results}</p>
          <div className="perform-scroll">
          <table className="small-text mono perform-results">
            <thead>
              <tr>
                <th>{t.perform.colTrack}</th>
                <th>{t.perform.colStrength}</th>
                <th>{t.perform.colChroma}</th>
                <th>{t.perform.colLag}</th>
                <th>{t.perform.colBpm}</th>
                <th>{t.perform.colKey}</th>
              </tr>
            </thead>
            <tbody>
              {results.map(([ti, m]) => (
                <tr key={ti} title={t.perform.source(fmt(m.source_bpm, 1), m.source_key ?? "—")}>
                  <td>{mix.tracks[ti]?.name || ti + 1}</td>
                  <td>{fmt(m.strength)}</td>
                  <td>{fmt(m.chroma_r)}</td>
                  <td>{m.lag_s == null || m.lag_beats == null ? "—" : t.perform.lag(m.lag_s, m.lag_beats)}</td>
                  <td>
                    {fmt(m.bpm, 1)}（{fmt(m.source_bpm, 1)}）
                  </td>
                  <td>
                    {m.key ?? "—"}（{m.source_key ?? "—"}）
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          </div>
        </>
      )}
      <p className="muted small-text">{t.perform.hint}</p>
    </div>
  );
}
