import { invoke } from "@tauri-apps/api/core";
import { Fragment, useCallback, useEffect, useState } from "react";
import { GM_PROGRAMS, keyName } from "./gm";
import { t } from "./i18n";
import { Pro, useMode } from "./mode";
import { errorText, type StemKindInfo, type Take, type TranscribePart, type TranscribeReport, type TranscribeStatus } from "./types";

/** What a stem not in the table gets (the same as "other"). */
const fallbackKind = (id: string): StemKindInfo => ({ id, label: "", family: "pitched", program: 0, drum_note: 0, default_on: true, transcribers: ["basic-pitch", "transkun"] });

/** Audio to MIDI (E7): transcribe the stems of a stem-separation take into MIDI tracks of a new mix.
 * E7d: finer stems (E6g) get their own transcribers, and a stem can run several to compare. */
export default function Transcribe({ take, disabled }: { take: Take; disabled: boolean }) {
  const [st, setSt] = useState<TranscribeStatus | null>(null);
  const [kinds, setKinds] = useState<StemKindInfo[]>([]);
  const [device, setDevice] = useState("auto");
  /** Transcribers per stem; unset = the default (empty list = not transcribed). */
  const [models, setModels] = useState<Record<string, string[]>>({});
  const [err, setErr] = useState("");
  const [last, setLast] = useState<TranscribeReport | null>(null);
  /** The result picked per stem for the next rebuild. */
  const [picks, setPicks] = useState<Record<string, string>>({});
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
    invoke<StemKindInfo[]>("transcribe_kinds")
      .then(setKinds)
      .catch(() => setKinds([]));
  }, [poll]);
  const showReport = useCallback((r: TranscribeReport | null) => {
    setLast(r);
    setPicks(r?.picks ?? Object.fromEntries((r?.parts ?? []).filter((p) => p.picked !== false).map((p) => [p.stem, p.model])));
  }, []);
  const loadLast = useCallback(async () => {
    try {
      showReport(await invoke<TranscribeReport | null>("transcribe_last", { id: take.id }));
    } catch {
      showReport(null);
    }
  }, [take.id, showReport]);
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

  const stems = take.checks.filter((c) => c.stem).map((c) => c.stem!);
  if (!stems.length) return <p className="muted small-text">{t.midiOut.needStems}</p>;
  if (!st) return null;
  const mine = st.source === take.id;
  const pct = Math.round((st.pct ?? 0) * 100);
  const report = last;
  const tidy = pro ? { snap, grid, min_len: 0.03 } : { snap: 0, grid: 0.25, min_len: 0.03 };
  const transkun = st.features?.includes("transkun") ?? false;
  const kindOf = (s: string) => kinds.find((k) => k.id === s) ?? fallbackKind(s);
  const defaults = (s: string) => {
    const k = kindOf(s);
    if (!k.default_on) return [];
    return [s === "piano" && transkun ? "transkun" : k.transcribers[0]];
  };
  const chosenFor = (s: string) => (pro ? models[s] : undefined) ?? defaults(s);
  const chosen = stems.filter((s) => chosenFor(s).length > 0);
  const needsAddon = chosen.some((s) => chosenFor(s).some((m) => m !== "onset"));
  const canStart = kinds.length > 0 && chosen.length > 0 && (st.installed || !needsAddon);
  const toggle = (s: string, m: string, on: boolean) => {
    const cur = chosenFor(s);
    setModels({ ...models, [s]: on ? [...cur.filter((x) => x !== m), m] : cur.filter((x) => x !== m) });
  };
  const rebuild = async (withPicks: boolean) => {
    setErr("");
    setRebuilding(true);
    try {
      showReport(await invoke<TranscribeReport>("transcribe_rebuild", { id: take.id, tidy, picks: withPicks ? picks : null }));
    } catch (e) {
      setErr(errorText(e));
    }
    setRebuilding(false);
  };
  const byStem = new Map<string, TranscribePart[]>();
  for (const p of report?.parts ?? []) byStem.set(p.stem, [...(byStem.get(p.stem) ?? []), p]);
  const compared = [...byStem.values()].some((rows) => rows.length > 1);
  const picksChanged = report != null && [...byStem.entries()].some(([s, rows]) => rows.length > 1 && (rows.find((r) => r.picked !== false)?.model ?? rows[0].model) !== picks[s]);
  const anyDrums = (report?.parts ?? []).some((p) => p.drums || p.stem === "drums");
  const name = (s: string) => t.stems.names[s] ?? (kindOf(s).label || s);

  return (
    <div className="stems">
      {!st.installed && st.state !== "installing" && (
        <>
          <p className="small-text">{t.midiOut.notInstalled}</p>
          {stems.some((s) => kindOf(s).family === "drum_part") && <p className="muted small-text">{t.midiOut.noAddon}</p>}
          <button disabled={disabled} onClick={() => call("transcribe_install")}>
            {t.midiOut.install}
          </button>
        </>
      )}
      {st.state !== "installing" && (st.installed || stems.some((s) => kindOf(s).family === "drum_part")) && (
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
              disabled={disabled || !canStart}
              onClick={() =>
                call("transcribe_start", {
                  input: { id: take.id, device: pro ? device : "auto", tidy, stems: chosen, models: Object.fromEntries(chosen.map((s) => [s, chosenFor(s)])) },
                })
              }
            >
              {pro ? t.midiOut.start(chosen.length) : t.uiMode.buttons.midiOut(chosen.length)}
            </button>
          )}
        </div>
      )}
      {pro && kinds.length > 0 && st.state !== "installing" && (
        <>
          <div className="row tools">
            {stems.map((s) => (
              <fieldset className="field" key={s}>
                <span>{name(s)}</span>
                {kindOf(s)
                  .transcribers.filter((m) => m !== "transkun" || transkun)
                  .map((m) => (
                    <label key={m} className="small-text">
                      <input type="checkbox" checked={chosenFor(s).includes(m)} disabled={active} onChange={(e) => toggle(s, m, e.target.checked)} /> {t.midiOut.models[m] ?? m}
                    </label>
                  ))}
              </fieldset>
            ))}
          </div>
          <p className="muted small-text">{t.midiOut.chooseHelp}</p>
        </>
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
            <button disabled={disabled || active || rebuilding} onClick={() => rebuild(false)}>
              {rebuilding ? t.midiOut.rebuilding : t.midiOut.rebuild}
            </button>
          )}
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
                {anyDrums && <th>{t.midiOut.cols.hits}</th>}
                {anyDrums && <th title={t.midiOut.onsetHelp}>{t.midiOut.cols.onset}</th>}
                <th title={t.midiOut.programHelp}>{t.midiOut.cols.program}</th>
                {compared && <th>{t.midiOut.cols.pick}</th>}
              </tr>
            </thead>
            <tbody>
              {[...byStem.entries()].map(([stem, rows]) => (
                <Fragment key={stem}>
                  {rows.map((p, i) => {
                    const drums = p.drums ?? p.stem === "drums";
                    return (
                      <tr key={`${stem}-${p.model}`}>
                        <td>{i === 0 ? name(stem) : ""}</td>
                        <td className="mono">{i > 0 || p.level_db == null ? "" : p.level_db.toFixed(1)}</td>
                        <td className="mono">{t.midiOut.models[p.model] ?? p.model}</td>
                        <td className="mono">{p.notes}</td>
                        <td className="mono">{p.low == null || p.high == null ? "—" : drums ? t.midiOut.drumKeys(p.low, p.high) : `${keyName(p.low)}–${keyName(p.high)}`}</td>
                        <td className="mono">{p.max_polyphony}</td>
                        <td className="mono">{p.chroma_r == null ? "—" : p.chroma_r.toFixed(2)}</td>
                        {anyDrums && <td className="mono">{p.classes ? t.midiOut.drumHits(p.classes) : "—"}</td>}
                        {anyDrums && (
                          <td className="mono" title={p.onset ? `P ${p.onset.precision ?? "—"}・R ${p.onset.recall ?? "—"}` : undefined}>
                            {p.onset ? t.midiOut.onsetCell(p.onset.f1, p.onset.hits, p.onset.onsets) : "—"}
                          </td>
                        )}
                        <td className="mono">{drums ? "—" : p.program == null ? "—" : `${p.program} ${GM_PROGRAMS[p.program] ?? ""}`}</td>
                        {compared && (
                          <td>
                            {rows.length > 1 ? (
                              <label className="small-text">
                                <input type="radio" name={`pick-${stem}`} checked={picks[stem] === p.model} disabled={active || rebuilding} onChange={() => setPicks({ ...picks, [stem]: p.model })} />{" "}
                                {t.midiOut.pick}
                              </label>
                            ) : (
                              "✓"
                            )}
                          </td>
                        )}
                      </tr>
                    );
                  })}
                </Fragment>
              ))}
            </tbody>
          </table>
          {compared && (
            <button disabled={disabled || active || rebuilding || !picksChanged} onClick={() => rebuild(true)}>
              {rebuilding ? t.midiOut.rebuilding : t.midiOut.rebuildPicks}
            </button>
          )}
          {report.skipped.length > 0 && <p className="small-text">{t.midiOut.skipped(report.gate_db, report.skipped.map((k) => `${name(k.stem)} ${k.level_db.toFixed(1)} dBFS`).join("、"))}</p>}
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
