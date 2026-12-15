import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useMemo, useState } from "react";
import { t } from "./i18n";
import { errorText, type EditOp, type Mix, type StemsStatus, type Take } from "./types";

/** Rust `finesep` types (E6g / G4). */
type Row = { id: string; label: string; parent: string | null };
type Download = { ckpt_url: string; ckpt_bytes: number; ckpt_sha256: string; config_url: string; config_bytes: number };
type Model = {
  id: string;
  label: string;
  arch: "demucs" | "bs_roformer" | "mel_roformer" | "mdx23c" | "extract";
  accepts: string[];
  stems: [string, string][];
  download: Download | null;
  license: string;
  note: string;
  measured_per_s: [number, number] | null;
};
type ModelEntry = { model: Model; files: boolean; ready: boolean; source: { verified?: boolean } | null; folder: string };
type Catalog = {
  rows: Row[];
  models: ModelEntry[];
  stems_installed: boolean;
  base_installed: boolean;
  download: { model: string | null; done: number; total: number | null; error: string | null };
  status: StemsStatus;
  waiting: number;
  gate_db: number;
  overlap_r: number;
};
type Measures = { level_db: number; rms_db: number; lufs: number | null; share_pct: number; r_rest: number | null; silent: boolean };
type CellRef = { run: string; row: string };
type Cell = { row: string; name: string; file: string; measures: Measures };
type Run = {
  id: string;
  model: string;
  input: CellRef | null;
  state: "queued" | "running" | "done" | "failed" | "cancelled" | "skipped";
  error: string | null;
  job: string | null;
  device: string | null;
  elapsed_s: number | null;
  estimate_s: number | null;
  cells: Cell[];
  leftover_db: number | null;
};
type Pick = { row: string; runs: string[] };
type Session = { id: string; created: string; source: { title?: string }; sr: number; frames: number; runs: Run[]; picks: Pick[]; made: string[] };
type Report = {
  picks: { row: string; runs: string[]; measures: Measures }[];
  residual: Measures;
  overlaps: { a: string; b: string; r: number }[];
  sum_max_err: number | null;
  sum_max_err_db: number | null;
};

const f = t.fineSep;

/** Finer stem separation (E6g) with AI extract (G4): runs of several models, a grid to compare
 * and pick per stem, and a new take whose stems (plus a residual) add up to the mix. */
export default function FineSep({ take, variant, ops, disabled, onDone }: { take: Take; variant: number; ops: EditOp[]; disabled: boolean; onDone?: () => void }) {
  const [cat, setCat] = useState<Catalog | null>(null);
  const [sessions, setSessions] = useState<Session[]>([]);
  const [sess, setSess] = useState<Session | null>(null);
  const [model, setModel] = useState("htdemucs_6s");
  const [input, setInput] = useState("");
  const [device, setDevice] = useState("auto");
  const [picks, setPicks] = useState<Record<string, string[]>>({});
  const [report, setReport] = useState<Report | null>(null);
  const [reportErr, setReportErr] = useState("");
  const [made, setMade] = useState<{ id: string; report: Report } | null>(null);
  const [urls, setUrls] = useState<Record<string, { ckpt: string; config: string }>>({});
  const [audio, setAudio] = useState<string | null>(null);
  const [err, setErr] = useState("");
  const [note, setNote] = useState("");

  const rows = cat?.rows ?? [];
  const label = (row: string) => (row === "residual" ? f.residualName : rows.find((r) => r.id === row)?.label ?? row);
  const modelOf = (id: string) => cat?.models.find((m) => m.model.id === id)?.model;

  const loadCatalog = useCallback(async () => {
    try {
      setCat(await invoke<Catalog>("finesep_catalog"));
    } catch (e) {
      setErr(errorText(e));
    }
  }, []);
  const loadSessions = useCallback(async () => {
    try {
      const list = await invoke<Session[]>("finesep_sessions", { take: take.id });
      setSessions(list);
      return list;
    } catch (e) {
      setErr(errorText(e));
      return [];
    }
  }, [take.id]);
  const open = useCallback(async (id: string) => {
    try {
      const s = await invoke<Session>("finesep_open", { session: id });
      setSess(s);
      return s;
    } catch (e) {
      setErr(errorText(e));
      return null;
    }
  }, []);

  useEffect(() => {
    loadCatalog();
    loadSessions().then((list) => {
      const s = list[0] ?? null;
      setSess(s);
      setPicks(Object.fromEntries((s?.picks ?? []).map((p) => [p.row, p.runs])));
    });
    setMade(null);
  }, [take.id, loadCatalog, loadSessions]);

  // follow runs while any is waiting or the worker is busy
  const busy = !!sess?.runs.some((r) => r.state === "queued" || r.state === "running") || cat?.status.state === "running" || !!cat?.download.model;
  useEffect(() => {
    if (!busy) return;
    const timer = window.setInterval(() => {
      loadCatalog();
      if (sess) open(sess.id);
    }, 1500);
    return () => window.clearInterval(timer);
  }, [busy, sess?.id, loadCatalog, open]); // eslint-disable-line react-hooks/exhaustive-deps

  const pickList: Pick[] = useMemo(() => Object.entries(picks).filter(([, runs]) => runs.length > 0).map(([row, runs]) => ({ row, runs })), [picks]);
  // measure the picks whenever they change
  useEffect(() => {
    if (!sess || pickList.length === 0) {
      setReport(null);
      setReportErr("");
      return;
    }
    let live = true;
    const timer = window.setTimeout(async () => {
      try {
        const r = await invoke<Report>("finesep_report", { session: sess.id, picks: pickList });
        if (live) (setReport(r), setReportErr(""));
      } catch (e) {
        if (live) (setReport(null), setReportErr(errorText(e)));
      }
    }, 300);
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [sess?.id, pickList]); // eslint-disable-line react-hooks/exhaustive-deps

  const call = async <T,>(cmd: string, args?: Record<string, unknown>): Promise<T | null> => {
    setErr("");
    setNote("");
    try {
      return await invoke<T>(cmd, args);
    } catch (e) {
      setErr(errorText(e));
      return null;
    } finally {
      loadCatalog();
    }
  };

  /** A command without a result: whether it went through. */
  const act = async (cmd: string, args?: Record<string, unknown>): Promise<boolean> => {
    setErr("");
    setNote("");
    try {
      await invoke(cmd, args);
      return true;
    } catch (e) {
      setErr(errorText(e));
      return false;
    } finally {
      loadCatalog();
    }
  };

  const newSession = async () => {
    const s = await call<Session>("finesep_create", { input: { id: take.id, variant, ops } });
    if (s) {
      setSess(s);
      setPicks({});
      setMade(null);
      loadSessions();
    }
  };
  const chooseSession = (id: string) => {
    const s = sessions.find((x) => x.id === id) ?? null;
    setSess(s);
    setPicks(Object.fromEntries((s?.picks ?? []).map((p) => [p.row, p.runs])));
    setMade(null);
    if (s) open(s.id);
  };
  const deleteSession = async () => {
    if (!sess || !window.confirm(f.confirmDelete)) return;
    if (await act("finesep_delete", { session: sess.id })) {
      const list = await loadSessions();
      setSess(list.find((x) => x.id !== sess.id) ?? null);
      setPicks({});
    }
  };

  const m = modelOf(model);
  const entry = cat?.models.find((x) => x.model.id === model);
  // inputs this model may run on: the mix and/or finished, non-silent cells of accepted rows
  const inputs = useMemo(() => {
    if (!m || !sess) return [] as { key: string; ref: CellRef | null; text: string }[];
    const out: { key: string; ref: CellRef | null; text: string }[] = [];
    if (m.accepts.includes("mix")) out.push({ key: "", ref: null, text: f.inputMix });
    for (const r of sess.runs.filter((x) => x.state === "done")) {
      for (const c of r.cells.filter((c) => m.accepts.includes(c.row))) {
        out.push({ key: `${r.id}:${c.row}`, ref: { run: r.id, row: c.row }, text: f.inputCell(r.id, modelOf(r.model)?.label ?? r.model, label(c.row)) + (c.measures.silent ? `（${f.silent(c.measures.level_db)}）` : "") });
      }
    }
    return out;
  }, [m, sess, cat]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (!inputs.some((i) => i.key === input)) setInput(inputs[0]?.key ?? "");
  }, [inputs, input]);

  const runIt = async () => {
    if (!sess) return;
    const ref = inputs.find((i) => i.key === input)?.ref ?? null;
    const s = await call<Session>("finesep_run", { session: sess.id, model, input: ref, device });
    if (s) setSess(s);
  };

  const download = (id: string) => act("finesep_download", { id, ckptUrl: urls[id]?.ckpt || null, configUrl: urls[id]?.config || null });
  const ownFiles = async (id: string) => {
    const { open: pick } = await import("@tauri-apps/plugin-dialog");
    const ckpt = await pick({ title: f.pickCkpt, filters: [{ name: "checkpoint", extensions: ["ckpt", "pth", "th"] }] }).catch(() => null);
    if (!ckpt || Array.isArray(ckpt)) return;
    const config = await pick({ title: f.pickConfig, filters: [{ name: "yaml", extensions: ["yaml", "yml"] }] }).catch(() => null);
    if (!config || Array.isArray(config)) return;
    await act("finesep_import", { id, ckpt, config });
  };

  const play = async (what: { kind: "mix" | "cell" | "without"; cell?: CellRef }) => {
    if (!sess) return;
    const p = await call<string>("finesep_preview", { session: sess.id, what });
    if (p) setAudio(`${convertFileSrc(p)}?v=${Date.now()}`);
  };

  const toggle = (row: string, run: string) =>
    setPicks((cur) => {
      const have = cur[row] ?? [];
      return { ...cur, [row]: have.includes(run) ? have.filter((x) => x !== run) : [...have, run] };
    });

  const make = async () => {
    if (!sess) return;
    const r = await call<{ take_id: string; report: Report }>("finesep_make", { session: sess.id, picks: pickList });
    if (r) {
      setMade({ id: r.take_id, report: r.report });
      onDone?.();
      open(sess.id);
    }
  };

  const toMix = async () => {
    if (!made) return;
    const stems = [...made.report.picks.map((p) => p.row), "residual"];
    const mix: Mix = {
      id: "",
      name: f.from(take.title),
      master: null,
      tracks: stems.map((s, i) => ({
        name: label(s),
        gain_db: 0,
        pan: 0,
        mute: false,
        solo: false,
        clips: [{ take: made.id, variant: i + 1, start: 0, offset: 0, length: null, gain_db: 0, fade_in: 0, fade_out: 0 }],
      })),
    };
    const saved = await call<Mix>("mix_save", { mix });
    if (saved) setNote(f.mixMade(saved.name));
  };

  if (!cat) return err ? <p className="error small-text">{err}</p> : null;
  const doneRuns = sess?.runs.filter((r) => r.state === "done") ?? [];
  const gridRows = rows.filter((r) => doneRuns.some((run) => run.cells.some((c) => c.row === r.id)));
  const st = cat.status;
  const extract = m?.arch === "extract";

  return (
    <div className="finesep">
      <h4>{f.title}</h4>
      <p className="muted small-text">{f.intro}</p>
      {!cat.stems_installed && <p className="small-text">{f.needStems}</p>}

      <div className="row tools">
        <label className="field">
          <span>{f.sessions}</span>
          <select value={sess?.id ?? ""} onChange={(e) => chooseSession(e.target.value)}>
            {sessions.length === 0 && <option value="">{f.none}</option>}
            {sessions.map((s) => (
              <option key={s.id} value={s.id}>
                {f.sessionLabel(s.id, s.runs.length)}
              </option>
            ))}
          </select>
        </label>
        <button disabled={disabled} onClick={newSession}>
          {f.newSession}
        </button>
        {sess && (
          <button className="link" onClick={deleteSession}>
            {f.delete}
          </button>
        )}
      </div>

      <details className="small-text">
        <summary>{f.models}</summary>
        <table className="small-text midi-report">
          <thead>
            <tr>
              <th>{f.cols.model}</th>
              <th>{f.cols.input}</th>
              <th>{f.cols.size}</th>
              <th>{f.cols.license}</th>
              <th>{f.cols.state}</th>
            </tr>
          </thead>
          <tbody>
            {cat.models.map(({ model: x, files, ready, source }) => (
              <tr key={x.id}>
                <td title={x.note}>
                  {x.label}
                  <div className="muted">{x.note}</div>
                </td>
                <td>{x.accepts.map((a) => f.accepts[a] ?? a).join("／")}</td>
                <td className="mono">{x.download ? `${(x.download.ckpt_bytes / 1e6).toFixed(0)} MB` : "—"}</td>
                <td>{x.license}</td>
                <td>
                  {ready ? f.ready : x.arch === "extract" ? f.needBase : files ? f.needStems : f.needFiles}
                  {files && x.download && <div className="muted">{source?.verified ? f.verified : f.unverified}</div>}
                  {x.download && !files && (
                    <div>
                      {cat.download.model === x.id ? (
                        <>
                          <span className="mono">{f.downloading(cat.download.done, cat.download.total)}</span>{" "}
                          <button className="link" onClick={() => act("finesep_download_cancel")}>
                            {f.cancelDownload}
                          </button>
                        </>
                      ) : (
                        <button disabled={!!cat.download.model} onClick={() => download(x.id)}>
                          {f.download}
                        </button>
                      )}{" "}
                      <button className="link" onClick={() => ownFiles(x.id)}>
                        {f.ownFiles}
                      </button>
                      <details>
                        <summary>{f.urls}</summary>
                        <label className="field">
                          <span>{f.ckptUrl}</span>
                          <input value={urls[x.id]?.ckpt ?? x.download.ckpt_url} onChange={(e) => setUrls({ ...urls, [x.id]: { ckpt: e.target.value, config: urls[x.id]?.config ?? x.download!.config_url } })} />
                        </label>
                        <label className="field">
                          <span>{f.configUrl}</span>
                          <input value={urls[x.id]?.config ?? x.download.config_url} onChange={(e) => setUrls({ ...urls, [x.id]: { ckpt: urls[x.id]?.ckpt ?? x.download!.ckpt_url, config: e.target.value } })} />
                        </label>
                        <p className="muted">{f.unverified}</p>
                      </details>
                    </div>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {cat.download.error && <p className="error">{cat.download.error}</p>}
      </details>

      {sess && (
        <>
          <div className="row tools">
            <label className="field">
              <span>{f.cols.model}</span>
              <select value={model} onChange={(e) => setModel(e.target.value)}>
                {cat.models.map(({ model: x }) => (
                  <option key={x.id} value={x.id}>
                    {x.label}
                  </option>
                ))}
              </select>
            </label>
            <label className="field">
              <span>{f.runInput}</span>
              <select value={input} onChange={(e) => setInput(e.target.value)}>
                {inputs.map((i) => (
                  <option key={i.key} value={i.key}>
                    {i.text}
                  </option>
                ))}
              </select>
            </label>
            {!extract && (
              <label className="field">
                <span>{f.device}</span>
                <select value={device} onChange={(e) => setDevice(e.target.value)}>
                  {Object.entries(t.stems.devices).map(([k, v]) => (
                    <option key={k} value={k}>
                      {v}
                    </option>
                  ))}
                </select>
              </label>
            )}
            <button className="primary" disabled={disabled || !entry?.ready || inputs.length === 0} onClick={runIt}>
              {f.run}
            </button>
          </div>
          <p className="muted small-text">
            {f.estimate(
              m?.arch === "extract" ? null : m?.measured_per_s ? Math.round(m.measured_per_s[device === "cpu" ? 1 : 0] * (sess.frames / sess.sr)) : null,
            )}
          </p>
          {extract && <p className="small-text">{f.extractNote}</p>}

          {sess.runs.length > 0 && (
            <details open className="small-text">
              <summary>{f.runs}</summary>
              <table className="small-text midi-report">
                <thead>
                  <tr>
                    {Object.values(f.runCols).map((c) => (
                      <th key={c} title={c === f.runCols.left ? f.leftHelp : undefined}>
                        {c}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {sess.runs.map((r) => (
                    <tr key={r.id}>
                      <td className="mono">{r.id}</td>
                      <td>{modelOf(r.model)?.label ?? r.model}</td>
                      <td>{r.input ? `${r.input.run} ${label(r.input.row)}` : f.inputMix}</td>
                      <td>
                        {f.states[r.state] ?? r.state}
                        {r.state === "running" && st.state === "running" && st.source === sess.id && st.model === r.model && ` ${f.phase[st.phase] ?? st.phase} ${Math.round(st.pct * 100)}%`}
                        {r.error && <div className="error">{r.error}</div>}
                      </td>
                      <td className="mono">{r.elapsed_s?.toFixed(1) ?? (r.estimate_s != null && r.state !== "done" ? `≈${r.estimate_s}` : "—")}</td>
                      <td>{r.device?.toUpperCase() ?? (r.job ? "ACE-Step" : "—")}</td>
                      <td className="mono">{r.leftover_db?.toFixed(1) ?? "—"}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
              {(st.state === "running" || cat.waiting > 0) && (
                <button onClick={() => act("finesep_cancel")}>{f.cancel}</button>
              )}
              {st.state === "failed" && st.log.length > 0 && <pre className="log">{st.log.join("\n")}</pre>}
            </details>
          )}

          <h4>{f.grid}</h4>
          <div className="row tools">
            <button onClick={() => play({ kind: "mix" })}>▶ {f.playMix}</button>
            {audio && <audio controls autoPlay src={audio} />}
          </div>
          {gridRows.length === 0 ? (
            <p className="muted small-text">{f.gridEmpty}</p>
          ) : (
            <div className="finesep-grid">
              <table className="small-text midi-report">
                <thead>
                  <tr>
                    <th />
                    {doneRuns.map((r) => (
                      <th key={r.id} title={modelOf(r.model)?.note}>
                        {r.id} {modelOf(r.model)?.label ?? r.model}
                        {r.input && <div className="muted">← {r.input.run} {label(r.input.row)}</div>}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {gridRows.map((row) => (
                    <tr key={row.id}>
                      <th>
                        {row.parent ? "　" : ""}
                        {row.label}
                      </th>
                      {doneRuns.map((r) => {
                        const c = r.cells.find((x) => x.row === row.id);
                        if (!c) return <td key={r.id} />;
                        const ref = { run: r.id, row: row.id };
                        const on = (picks[row.id] ?? []).includes(r.id);
                        return (
                          <td key={r.id} className={c.measures.silent ? "muted" : undefined}>
                            <label>
                              <input type="checkbox" checked={on} onChange={() => toggle(row.id, r.id)} /> {f.pick}
                            </label>
                            <div className="mono">{c.measures.silent ? f.silent(c.measures.level_db) : f.cell(c.measures.lufs, c.measures.share_pct, c.measures.r_rest)}</div>
                            <button className="link" onClick={() => play({ kind: "cell", cell: ref })}>
                              ▶ {f.play}
                            </button>{" "}
                            <button className="link" onClick={() => play({ kind: "without", cell: ref })}>
                              ⊘ {f.without}
                            </button>
                          </td>
                        );
                      })}
                    </tr>
                  ))}
                </tbody>
              </table>
              <p className="muted small-text">{f.measuresHelp}</p>
            </div>
          )}

          {pickList.length > 0 && (
            <div className="small-text">
              <h4>{f.report}</h4>
              {reportErr && <p className="error">{reportErr}</p>}
              {report && (
                <>
                  <ul>
                    {report.picks.map((p) => (
                      <li key={p.row}>
                        {label(p.row)}（{p.runs.join("＋")}）：{f.cell(p.measures.lufs, p.measures.share_pct, p.measures.r_rest)}
                      </li>
                    ))}
                  </ul>
                  <p>{f.residual(report.residual.share_pct, report.residual.level_db)}</p>
                  {report.overlaps.map((o) => (
                    <p key={`${o.a}-${o.b}`} className="error">
                      {f.overlap(label(o.a), label(o.b), o.r)}
                    </p>
                  ))}
                </>
              )}
              <button className="primary" disabled={disabled || !report} onClick={make}>
                {f.make}
              </button>
            </div>
          )}
          {made && (
            <p className="small-text">
              {f.made(made.report.sum_max_err_db)}{" "}
              <button className="link" onClick={toMix}>
                {f.toMix}
              </button>
            </p>
          )}
        </>
      )}
      {note && <p className="small-text">{note}</p>}
      {err && <p className="error small-text">{err}</p>}
      <p className="muted small-text">{f.hint}</p>
    </div>
  );
}
