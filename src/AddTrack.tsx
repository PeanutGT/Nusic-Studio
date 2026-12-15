import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { t } from "./i18n";
import { Explain, Pro, useMode } from "./mode";
import {
  errorText,
  type AddMeasures,
  type AddMethod,
  type AddQueued,
  type BaseModelStatus,
  type EditOp,
  type Mix,
  type PerformPending,
  type StemsStatus,
  type Take,
} from "./types";

/** Rust `basemodel::TRACK_CLASSES` (ACE-Step TRACK_NAMES), same order. */
export const CLASSES = ["woodwinds", "brass", "fx", "synth", "strings", "percussion", "keyboard", "guitar", "bass", "drums", "backing_vocals", "vocals"];
/** Rust `addtrack::DEFAULT_METHOD`: turbo + stem filter until G0 measures the base model. */
const DEFAULT_METHOD: AddMethod = "turbo_filter";
const STRENGTHS = [0.3, 0.5, 0.7];
const MAX_TRACKS = 8;

export const fmtGB = (b: number) => `${(b / 1024 ** 3).toFixed(2)} GB`;
export const fmtDur = (s: number) => (s < 60 ? `${Math.round(s)} 秒` : `${Math.floor(s / 60)} 分 ${Math.round(s % 60)} 秒`);
const fmt = (x: number | null | undefined, d = 1) => (x == null ? "—" : x.toFixed(d));

/**
 * Add one instrument (G2, experimental): generate a track holding only the chosen instrument class,
 * aligned to the source, with lego on the base model or a turbo cover filtered by stem separation.
 * Mixer: the source is the whole mix or one track and the result joins this mix. Editor: the
 * source is the variant, and a new mix is made with it.
 */
export default function AddTrack({
  mix,
  selTrack,
  source,
  duration,
  rev,
  disabled,
  onQueued,
}: {
  mix?: Mix;
  /** Mixer: the selected track, offered as the source. */
  selTrack?: number;
  /** Editor: the variant being edited. */
  source?: { take: Take; variant: number; ops: EditOp[] };
  /** Length of the source, seconds (for the estimate). */
  duration: number;
  /** Bumped when results were placed, to reload the measurements. */
  rev?: number;
  disabled?: boolean;
  onQueued?: (p: PerformPending) => void;
}) {
  const [from, setFrom] = useState<"mix" | number>("mix");
  const [instrument, setInstrument] = useState("strings");
  const [caption, setCaption] = useState("");
  const [chosenMethod, setMethod] = useState<AddMethod>(DEFAULT_METHOD);
  const [chosenStrength, setStrength] = useState(0.5);
  // H1: beginner mode hides the method and strength; a new job then uses the defaults.
  const { pro } = useMode();
  const method = pro ? chosenMethod : DEFAULT_METHOD;
  const strength = pro ? chosenStrength : 0.5;
  const [estimate, setEstimate] = useState<number | null>(null);
  const [base, setBase] = useState<BaseModelStatus | null>(null);
  const [stems, setStems] = useState<StemsStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const [err, setErr] = useState("");
  const [results, setResults] = useState<[number, AddMeasures][]>([]);

  const pollBase = useCallback(async () => {
    try {
      setBase(await invoke<BaseModelStatus>("basemodel_status"));
    } catch (e) {
      setErr(errorText(e));
    }
  }, []);
  useEffect(() => {
    if (method === "lego") void pollBase();
    else invoke<StemsStatus>("stems_status").then(setStems, () => setStems(null));
  }, [method, pollBase]);
  useEffect(() => {
    if (!base?.downloading) return;
    const id = window.setInterval(pollBase, 1000);
    return () => window.clearInterval(id);
  }, [base?.downloading, pollBase]);
  useEffect(() => {
    let live = true;
    invoke<number>("addtrack_estimate", { method, seconds: duration }).then(
      (s) => live && setEstimate(s),
      () => live && setEstimate(null),
    );
    return () => {
      live = false;
    };
  }, [method, duration]);

  const tracksKey = mix?.tracks.map((x) => x.clips[0]?.take ?? "").join("|") ?? "";
  useEffect(() => {
    if (!mix) return;
    let live = true;
    invoke<[number, AddMeasures][]>("addtrack_results", { mix })
      .then((r) => live && setResults(r))
      .catch(() => live && setResults([]));
    return () => {
      live = false;
    };
  }, [tracksKey, rev]); // eslint-disable-line react-hooks/exhaustive-deps
  // offer the selected track as the source when it changes
  useEffect(() => {
    if (selTrack != null && mix?.tracks[selTrack] && (mix.tracks[selTrack].clips.length || mix.tracks[selTrack].midi)) setFrom(selTrack);
  }, [selTrack]); // eslint-disable-line react-hooks/exhaustive-deps

  const pending = (mix?.pending ?? []).filter((p) => p.add);
  const room = mix ? MAX_TRACKS - mix.tracks.length - (mix.pending?.length ?? 0) : 1;
  const hasEdits = !!source && source.ops.length > 0;
  const ready = method === "lego" ? !!base?.installed : !!stems?.installed;
  const can = !disabled && !busy && room > 0 && !hasEdits && ready && duration > 0;

  const submit = async () => {
    setBusy(true);
    setErr("");
    setNote("");
    try {
      const input = {
        instrument,
        caption: caption.trim(),
        method,
        strength: method === "turbo_filter" ? strength : null,
        ...(mix ? { mix, track: from === "mix" ? null : from } : { take: { id: source!.take.id, variant: source!.variant, ops: source!.ops } }),
      };
      const r = await invoke<AddQueued>("enqueue_add_track", { input });
      if (r.mix_name) setNote(t.addTrack.mixMade(r.mix_name));
      else {
        onQueued?.(r.pending);
        setNote(method === "lego" ? t.addTrack.queued : t.addTrack.queuedTurbo);
      }
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const baseBlock = method === "lego" && base && <BaseModelBlock base={base} poll={pollBase} onError={setErr} />;

  return (
    <div className="ai-edit addtrack">
      {mix && <h4>{t.addTrack.title}</h4>}
      {mix && <Explain text={t.uiMode.explain.addTrack} />}
      <p className="small-text warn-text">{t.addTrack.experimental}</p>
      {mix ? (
        <label className="field col">
          <span className="small-text">{t.addTrack.source}</span>
          <select value={String(from)} onChange={(e) => setFrom(e.target.value === "mix" ? "mix" : Number(e.target.value))}>
            <option value="mix">{t.addTrack.sourceMix}</option>
            {mix.tracks.map((tr, i) =>
              tr.clips.length || tr.midi ? (
                <option key={i} value={i}>
                  {t.addTrack.sourceTrack(tr.name || String(i + 1))}
                </option>
              ) : null,
            )}
          </select>
          <span className="muted small-text">{t.addTrack.sourceHint}</span>
        </label>
      ) : (
        <p className={`small-text${hasEdits ? " error" : " muted"}`}>{hasEdits ? t.addTrack.needNoEdits : t.addTrack.editorSource}</p>
      )}
      <label className="field col">
        <span className="small-text">{t.addTrack.instrument}</span>
        <select value={instrument} onChange={(e) => setInstrument(e.target.value)}>
          {CLASSES.map((c) => (
            <option key={c} value={c}>
              {t.addTrack.instruments[c]}
            </option>
          ))}
        </select>
      </label>
      <label className="field col">
        <span className="small-text">{t.addTrack.caption}</span>
        <textarea rows={2} maxLength={1000} value={caption} onChange={(e) => setCaption(e.target.value)} />
        <span className="muted small-text">{t.addTrack.captionHint}</span>
      </label>
      <Pro>
      <div className="field col">
        <span className="small-text">{t.addTrack.method}</span>
        <div className="chips" role="radiogroup" aria-label={t.addTrack.method}>
          {(["turbo_filter", "lego"] as AddMethod[]).map((m) => (
            <button key={m} role="radio" className={`chip${method === m ? " on" : ""}`} aria-checked={method === m} onClick={() => setMethod(m)}>
              {t.addTrack.methods[m]}
            </button>
          ))}
        </div>
        <span className="muted small-text">{t.addTrack.methodHint[method]}</span>
      </div>
      {method === "turbo_filter" && (
        <div className="field col">
          <span className="small-text">{t.addTrack.strength}</span>
          <div className="chips" role="radiogroup" aria-label={t.addTrack.strength}>
            {STRENGTHS.map((s) => (
              <button key={s} role="radio" className={`chip mono${strength === s ? " on" : ""}`} aria-checked={strength === s} onClick={() => setStrength(s)}>
                {s.toFixed(1)}
              </button>
            ))}
          </div>
          <span className="muted small-text">{t.addTrack.strengthHint}</span>
          {stems && !stems.installed && <span className="error small-text">{t.addTrack.stemsMissing}</span>}
        </div>
      )}
      </Pro>
      {!pro && stems && !stems.installed && <p className="error small-text">{t.addTrack.stemsMissing}</p>}
      {baseBlock}
      {estimate != null && duration > 0 && <p className="small-text mono">{t.addTrack.estimate(fmtDur(estimate))}</p>}
      <div className="row tools">
        <button className="primary" disabled={!can} onClick={submit}>
          {pro ? t.addTrack.submit : t.uiMode.buttons.addInstrument(t.addTrack.instruments[instrument].split("（")[0])}
        </button>
        {mix && <span className={`small-text${room <= 0 ? " error" : " muted"}`}>{t.addTrack.room(Math.max(0, room))}</span>}
      </div>
      {note && <p className="small-text">{note}</p>}
      {err && <p className="error small-text">{err}</p>}
      {pending.length > 0 && (
        <ul className="small-text">
          {pending.map((p) => (
            <li key={p.job}>
              {t.addTrack.pending}：{p.name}
            </li>
          ))}
        </ul>
      )}
      {results.length > 0 && mix && (
        <>
          <p className="small-text">{t.addTrack.results}</p>
          <div className="perform-scroll">
            <table className="small-text mono perform-results">
              <thead>
                <tr>
                  <th>{t.addTrack.colTrack}</th>
                  <th>{t.addTrack.colMethod}</th>
                  <th>{t.addTrack.colBpm}</th>
                  <th>{t.addTrack.colBpmDiff}</th>
                  <th>{t.addTrack.colLength}</th>
                  <th>{t.addTrack.colLag}</th>
                  <th>{t.addTrack.colLeak}</th>
                </tr>
              </thead>
              <tbody>
                {results.map(([ti, m]) => (
                  <tr
                    key={ti}
                    title={m.stem_shares.length ? t.addTrack.shares(m.stem_shares.map(([n, x]) => `${t.stems.names[n] ?? n} ${(x * 100).toFixed(1)}%`).join("、")) : undefined}
                  >
                    <td>{mix.tracks[ti]?.name || ti + 1}</td>
                    <td>{t.addTrack.methods[m.method]}</td>
                    <td>
                      {fmt(m.bpm)}（{fmt(m.source_bpm)}）
                    </td>
                    <td>{m.bpm_diff == null ? "—" : `${m.bpm_diff.toFixed(1)}${t.addTrack.pass(!!m.bpm_ok)}`}</td>
                    <td>
                      {t.addTrack.secs(m.length_diff_s)}
                      {t.addTrack.pass(m.length_ok)}
                    </td>
                    <td>{m.lag_s == null ? "—" : t.addTrack.secs(m.lag_s)}</td>
                    <td>{m.leak == null || !m.stem ? "—" : t.addTrack.leak(m.leak, t.stems.names[m.stem] ?? m.stem)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
      <p className="muted small-text">{t.addTrack.hint}</p>
    </div>
  );
}

/** The base model's state with download / pause / resume (G2, G3, G4). */
export function BaseModelBlock({ base, poll, onError }: { base: BaseModelStatus; poll: () => void; onError: (e: string) => void }) {
  return (
    <div className="small-text">
      {base.installed ? (
        <p className="muted">{t.addTrack.baseInstalled(base.folder)}</p>
      ) : base.downloading ? (
        <>
          <p className="mono" aria-live="polite">
            {t.addTrack.baseDownloading(fmtGB(base.have_bytes), fmtGB(base.total_bytes))}
          </p>
          <progress max={base.total_bytes} value={base.have_bytes} />
          <button onClick={() => invoke("basemodel_cancel").then(poll)}>{t.addTrack.baseCancel}</button>
        </>
      ) : (
        <>
          <p>
            {t.addTrack.baseMissing(fmtGB(base.total_bytes))}
            {base.disk_free_gb != null && ` ${t.addTrack.diskFree(base.disk_free_gb)}`}
          </p>
          <button
            onClick={async () => {
              onError("");
              try {
                await invoke("basemodel_install");
              } catch (e) {
                onError(errorText(e));
              }
              window.setTimeout(poll, 300);
            }}
          >
            {base.have_bytes > 0 ? t.addTrack.baseResume(fmtGB(base.have_bytes), fmtGB(base.total_bytes)) : t.addTrack.baseDownload}
          </button>
          {base.error && (
            <p className="error">
              {t.addTrack.baseFailed}
              {base.error}
            </p>
          )}
        </>
      )}
    </div>
  );
}
