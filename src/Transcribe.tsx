import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { keyName } from "./gm";
import { t } from "./i18n";
import { Pro, useMode } from "./mode";
import { errorText, type Take, type TranscribeReport, type TranscribeStatus } from "./types";

/** Audio to MIDI (E7): transcribe the stems of a stem-separation take into MIDI tracks of a new mix. */
export default function Transcribe({ take, disabled }: { take: Take; disabled: boolean }) {
  const [st, setSt] = useState<TranscribeStatus | null>(null);
  const [device, setDevice] = useState("auto");
  /** Transcriber per pitched stem; unset = the default (piano: Transkun when installed). */
  const [models, setModels] = useState<Record<string, string>>({});
  const [err, setErr] = useState("");
  const [last, setLast] = useState<TranscribeReport | null>(null);
  /** Snap strength 0..1 and grid in beats (applied when transcribing and when rebuilding). */
  const [snap, setSnap] = useState(0);
  const [grid, setGrid] = useState(0.25);
  const [rebuilding, setRebuilding] = useState(false);
  // H1: beginner mode hides device, grid and model choices; a new job then uses the defaults.
  const { pro } = useMode();

  const poll = useCallback(async () => {
    try {
      setSt(await invoke<TranscribeStatus>("transcribe_status"));
    } catch (e) {
      setErr(errorText(e));
    }
  }, []);
  useEffect(() => {
    poll();
  }, [poll]);
  const loadLast = useCallback(async () => {
    try {
      setLast(await invoke<TranscribeReport | null>("transcribe_last", { id: take.id }));
    } catch {
      setLast(null);
    }
  }, [take.id]);
  useEffect(() => {
    loadLast();
  }, [loadLast]);
  const active = st?.state === "running" || st?.state === "installing";
  const finished = st?.state === "done" && st.source === take.id;
  useEffect(() => {
    if (finished) loadLast();
  }, [finished, loadLast]);
  useEffect(() => {
    if (!active) return;
    const timer = window.setInterval(poll, 700);
    return () => window.clearInterval(timer);
  }, [active, poll]);

  const call = async (cmd: string, args?: Record<string, unknown>) => {
    setErr("");
    try {
      await invoke(cmd, args);
    } catch (e) {
      setErr(errorText(e));
    }
    poll();
  };

  const stems = take.checks.filter((c) => c.stem);
  if (!stems.length) return <p className="muted small-text">{t.midiOut.needStems}</p>;
  if (!st) return null;
  const mine = st.source === take.id;
  const pct = Math.round((st.pct ?? 0) * 100);
  const report = last;
  const tidy = pro ? { snap, grid, min_len: 0.03 } : { snap: 0, grid: 0.25, min_len: 0.03 };
  const rebuild = async () => {
    setErr("");
    setRebuilding(true);
    try {
      setLast(await invoke<TranscribeReport>("transcribe_rebuild", { id: take.id, tidy }));
    } catch (e) {
      setErr(errorText(e));
    }
    setRebuilding(false);
  };
  const transkun = st.features?.includes("transkun") ?? false;
  const pitched = stems.map((c) => c.stem!).filter((s) => s !== "drums");
  const modelOf = (s: string) => (pro ? models[s] : undefined) ?? (s === "piano" && transkun ? "transkun" : "basic-pitch");

  return (
    <div className="stems">
      {!st.installed && st.state !== "installing" ? (
        <>
          <p className="small-text">{t.midiOut.notInstalled}</p>
          <button disabled={disabled} onClick={() => call("transcribe_install")}>
            {t.midiOut.install}
          </button>
        </>
      ) : (
        <div className="row tools">
          <Pro>
          <label className="field">
            <span>{t.stems.device}</span>
            <select value={device} onChange={(e) => setDevice(e.target.value)} disabled={active}>
              {Object.entries(t.stems.devices).map(([k, v]) => (
                <option key={k} value={k}>
                  {v}
                </option>
              ))}
            </select>
          </label>
          </Pro>
          {active ? (
            <button onClick={() => call("transcribe_cancel")}>{t.stems.cancel}</button>
          ) : (
            <button
              className="primary"
              disabled={disabled || !st.installed}
              onClick={() => call("transcribe_start", { input: { id: take.id, device: pro ? device : "auto", tidy, models: Object.fromEntries(pitched.map((s) => [s, modelOf(s)])) } })}
            >
              {pro ? t.midiOut.start(stems.length) : t.uiMode.buttons.midiOut(stems.length)}
            </button>
          )}
        </div>
      )}
      {st.installed && pro && (
        <div className="row tools">
          <label className="field">
            <span>{t.midiOut.snap}</span>
            <select value={snap} onChange={(e) => setSnap(Number(e.target.value))} disabled={active || rebuilding}>
              {[0, 0.5, 1].map((v) => (
                <option key={v} value={v}>
                  {t.midiOut.snaps[String(v)]}
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            <span>{t.midiOut.grid}</span>
            <select value={grid} onChange={(e) => setGrid(Number(e.target.value))} disabled={active || rebuilding || snap === 0}>
              {Object.entries(t.midiOut.grids).map(([k, v]) => (
                <option key={k} value={k}>
                  {v}
                </option>
              ))}
            </select>
          </label>
          {last && (
            <button disabled={disabled || active || rebuilding} onClick={rebuild}>
              {rebuilding ? t.midiOut.rebuilding : t.midiOut.rebuild}
            </button>
          )}
        </div>
      )}
      {st.installed && transkun && pro && (
        <div className="row tools">
          {pitched.map((s) => (
            <label className="field" key={s}>
              <span>{t.stems.names[s] ?? s}</span>
              <select value={modelOf(s)} onChange={(e) => setModels({ ...models, [s]: e.target.value })} disabled={active}>
                {Object.entries(t.midiOut.models).map(([k, v]) => (
                  <option key={k} value={k}>
                    {v}
                  </option>
                ))}
              </select>
            </label>
          ))}
        </div>
      )}
      {st.installed && !transkun && st.state !== "installing" && (
        <p className="muted small-text">
          {t.midiOut.noTranskun}{" "}
          <button className="link" disabled={disabled || active} onClick={() => call("transcribe_install")}>
            {t.midiOut.reinstall}
          </button>
        </p>
      )}
      {active && (
        <p className="small-text mono" aria-live="polite">
          {mine || st.state === "installing" ? `${t.midiOut.phase[st.phase] ?? st.phase} ${st.state === "running" ? `${pct}%` : ""}` : t.midiOut.busyOther}
        </p>
      )}
      {active && st.state === "running" && <progress max={100} value={pct} />}
      {report && (
        <>
          <p className="small-text">{finished ? t.midiOut.done(st.elapsed_s, st.device, report.tempo.bpm, report.tempo.beats_per_bar) : t.midiOut.lastRun(report.tempo.bpm, report.tempo.beats_per_bar)}</p>
          <table className="small-text midi-report">
            <thead>
              <tr>
                <th>{t.midiOut.cols.stem}</th>
                <th>{t.midiOut.cols.level}</th>
                <th>{t.midiOut.cols.model}</th>
                <th>{t.midiOut.cols.notes}</th>
                <th>{t.midiOut.cols.range}</th>
                <th>{t.midiOut.cols.poly}</th>
                <th title={t.midiOut.chromaHelp}>{t.midiOut.cols.chroma}</th>
              </tr>
            </thead>
            <tbody>
              {report.parts.map((p) => (
                <tr key={p.stem}>
                  <td>{t.stems.names[p.stem] ?? p.stem}</td>
                  <td className="mono">{p.level_db == null ? "—" : p.level_db.toFixed(1)}</td>
                  <td className="mono">{p.model}</td>
                  <td className="mono">{p.notes}</td>
                  <td className="mono">{p.low == null || p.high == null ? "—" : p.stem === "drums" ? t.midiOut.drumKeys(p.low, p.high) : `${keyName(p.low)}–${keyName(p.high)}`}</td>
                  <td className="mono">{p.max_polyphony}</td>
                  <td className="mono">{p.chroma_r == null ? "—" : p.chroma_r.toFixed(2)}</td>
                </tr>
              ))}
            </tbody>
          </table>
          {report.skipped.length > 0 && (
            <p className="small-text">{t.midiOut.skipped(report.gate_db, report.skipped.map((k) => `${t.stems.names[k.stem] ?? k.stem} ${k.level_db.toFixed(1)} dBFS`).join("、"))}</p>
          )}
        </>
      )}
      {st.state === "failed" && (
        <details className="small-text error">
          <summary>
            {t.midiOut.failed}
            {st.error}
          </summary>
          <pre className="log">{st.log.join("\n")}</pre>
        </details>
      )}
      {st.state === "cancelled" && <p className="muted small-text">{t.stems.cancelled}</p>}
      {err && <p className="error small-text">{err}</p>}
      <p className="muted small-text">{t.midiOut.hint}</p>
    </div>
  );
}
