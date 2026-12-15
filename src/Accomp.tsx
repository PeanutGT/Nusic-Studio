import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { BaseModelBlock, CLASSES, fmtDur } from "./AddTrack";
import { t } from "./i18n";
import { Explain, Pro, useMode } from "./mode";
import {
  errorText,
  type AccompMeasures,
  type AccompMethod,
  type AddQueued,
  type BaseModelStatus,
  type EditOp,
  type Mix,
  type PerformPending,
  type StemsStatus,
  type Take,
} from "./types";

/** Rust `accomp::DEFAULT_METHOD`: turbo cover until G0 measures the base model. */
const DEFAULT_METHOD: AccompMethod = "turbo_cover";
const STRENGTHS = [0.3, 0.5, 0.7];
const MAX_TRACKS = 8;

type Plan = { estimate_s: number; model: string; stems: string[] };

const fmt = (x: number | null | undefined, d = 1) => (x == null ? "—" : x.toFixed(d));

/**
 * Complete the accompaniment (G3, experimental): from a track (recording, G1 result, MIDI, audio),
 * the whole mix, or the editor's variant, generate a full accompaniment with the chosen classes
 * (ACE-Step complete on the base model, or a turbo cover), split it into stems and place the stems
 * of those classes as new tracks from 0 s. The source track is never changed.
 */
export default function Accomp({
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
  const firstTrack = mix?.tracks.findIndex((x) => x.clips.length || x.midi) ?? -1;
  const [from, setFrom] = useState<"mix" | number>(firstTrack >= 0 ? firstTrack : "mix");
  const [classes, setClasses] = useState<string[]>(["drums", "bass", "keyboard"]);
  const [caption, setCaption] = useState("");
  const [chosenMethod, setMethod] = useState<AccompMethod>(DEFAULT_METHOD);
  const [chosenStrength, setStrength] = useState(0.5);
  // H1: beginner mode hides the method and strength; a new job then uses the defaults.
  const { pro } = useMode();
  const method = pro ? chosenMethod : DEFAULT_METHOD;
  const strength = pro ? chosenStrength : 0.5;
  const [plan, setPlan] = useState<Plan | null>(null);
  const [base, setBase] = useState<BaseModelStatus | null>(null);
  const [stems, setStems] = useState<StemsStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const [err, setErr] = useState("");
  const [results, setResults] = useState<[number[], AccompMeasures][]>([]);

  const pollBase = useCallback(async () => {
    try {
      setBase(await invoke<BaseModelStatus>("basemodel_status"));
    } catch (e) {
      setErr(errorText(e));
    }
  }, []);
  useEffect(() => {
    invoke<StemsStatus>("stems_status").then(setStems, () => setStems(null));
    if (method === "complete") void pollBase();
  }, [method, pollBase]);
  useEffect(() => {
    if (!base?.downloading) return;
    const id = window.setInterval(pollBase, 1000);
    return () => window.clearInterval(id);
  }, [base?.downloading, pollBase]);
  const classKey = classes.join(",");
  useEffect(() => {
    let live = true;
    invoke<Plan>("accomp_plan", { method, seconds: duration, classes }).then(
      (p) => live && setPlan(p),
      () => live && setPlan(null),
    );
    return () => {
      live = false;
    };
  }, [method, duration, classKey]); // eslint-disable-line react-hooks/exhaustive-deps

  const tracksKey = mix?.tracks.map((x) => x.clips[0]?.take ?? "").join("|") ?? "";
  useEffect(() => {
    if (!mix) return;
    let live = true;
    invoke<[number[], AccompMeasures][]>("accomp_results", { mix })
      .then((r) => live && setResults(r))
      .catch(() => live && setResults([]));
    return () => {
      live = false;
    };
  }, [tracksKey, rev]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (selTrack != null && mix?.tracks[selTrack] && (mix.tracks[selTrack].clips.length || mix.tracks[selTrack].midi)) setFrom(selTrack);
  }, [selTrack]); // eslint-disable-line react-hooks/exhaustive-deps

  const toggle = (c: string) => setClasses((cs) => (cs.includes(c) ? cs.filter((x) => x !== c) : CLASSES.filter((x) => x === c || cs.includes(x))));
  const pending = (mix?.pending ?? []).filter((p) => p.accomp);
  const room = mix ? MAX_TRACKS - mix.tracks.length - (mix.pending?.length ?? 0) : MAX_TRACKS - 1;
  const hasEdits = !!source && source.ops.length > 0;
  const ready = !!stems?.installed && (method === "turbo_cover" || !!base?.installed);
  const can = !disabled && !busy && room > 0 && !hasEdits && ready && duration > 0 && classes.length > 0;
  const stemNames = (list: string[]) => list.map((s) => t.stems.names[s] ?? s).join("、");

  const submit = async () => {
    setBusy(true);
    setErr("");
    setNote("");
    try {
      const input = {
        classes,
        caption: caption.trim(),
        method,
        strength: method === "turbo_cover" ? strength : null,
        ...(mix ? { mix, track: from === "mix" ? null : from } : { take: { id: source!.take.id, variant: source!.variant, ops: source!.ops } }),
      };
      const r = await invoke<AddQueued>("enqueue_accomp", { input });
      if (r.mix_name) setNote(t.addTrack.mixMade(r.mix_name));
      else {
        onQueued?.(r.pending);
        setNote(t.accomp.queued);
      }
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="ai-edit addtrack">
      {mix && <h4>{t.accomp.title}</h4>}
      {mix && <Explain text={t.uiMode.explain.accomp} />}
      <p className="small-text warn-text">{t.accomp.experimental}</p>
      {mix ? (
        <label className="field col">
          <span className="small-text">{t.accomp.source}</span>
          <select value={String(from)} onChange={(e) => setFrom(e.target.value === "mix" ? "mix" : Number(e.target.value))}>
            {mix.tracks.map((tr, i) =>
              tr.clips.length || tr.midi ? (
                <option key={i} value={i}>
                  {t.addTrack.sourceTrack(tr.name || String(i + 1))}
                  {tr.midi ? `（${t.midi.tag}）` : ""}
                </option>
              ) : null,
            )}
            <option value="mix">{t.addTrack.sourceMix}</option>
          </select>
          <span className="muted small-text">{t.accomp.sourceHint}</span>
        </label>
      ) : (
        <p className={`small-text${hasEdits ? " error" : " muted"}`}>{hasEdits ? t.addTrack.needNoEdits : t.accomp.editorSource}</p>
      )}
      <div className="field col">
        <span className="small-text">{t.accomp.classes}</span>
        <div className="chips" role="group" aria-label={t.accomp.classes}>
          {CLASSES.map((c) => (
            <button key={c} className={`chip${classes.includes(c) ? " on" : ""}`} aria-pressed={classes.includes(c)} onClick={() => toggle(c)}>
              {t.addTrack.instruments[c]}
            </button>
          ))}
        </div>
        <span className="muted small-text">{t.accomp.classesHint}</span>
        {plan && classes.length > 0 && <span className="small-text">{t.accomp.stemsNeeded(stemNames(plan.stems), plan.model)}</span>}
        {mix && plan && room > 0 && room < plan.stems.length && <span className="small-text warn-text">{t.accomp.roomShort(room, plan.stems.length)}</span>}
      </div>
      <label className="field col">
        <span className="small-text">{t.accomp.caption}</span>
        <textarea rows={2} maxLength={1000} value={caption} onChange={(e) => setCaption(e.target.value)} />
        <span className="muted small-text">{t.accomp.captionHint}</span>
      </label>
      <Pro>
      <div className="field col">
        <span className="small-text">{t.accomp.method}</span>
        <div className="chips" role="radiogroup" aria-label={t.accomp.method}>
          {(["turbo_cover", "complete"] as AccompMethod[]).map((m) => (
            <button key={m} role="radio" className={`chip${method === m ? " on" : ""}`} aria-checked={method === m} onClick={() => setMethod(m)}>
              {t.accomp.methods[m]}
            </button>
          ))}
        </div>
        <span className="muted small-text">{t.accomp.methodHint[method]}</span>
      </div>
      {method === "turbo_cover" && (
        <div className="field col">
          <span className="small-text">{t.accomp.strength}</span>
          <div className="chips" role="radiogroup" aria-label={t.accomp.strength}>
            {STRENGTHS.map((s) => (
              <button key={s} role="radio" className={`chip mono${strength === s ? " on" : ""}`} aria-checked={strength === s} onClick={() => setStrength(s)}>
                {s.toFixed(1)}
              </button>
            ))}
          </div>
          <span className="muted small-text">{t.accomp.strengthHint}</span>
        </div>
      )}
      </Pro>
      {stems && !stems.installed && <p className="error small-text">{t.accomp.stemsMissing}</p>}
      {method === "complete" && base && <BaseModelBlock base={base} poll={pollBase} onError={setErr} />}
      {plan && duration > 0 && <p className="small-text mono">{t.accomp.estimate(fmtDur(plan.estimate_s))}</p>}
      <div className="row tools">
        <button className="primary" disabled={!can} onClick={submit}>
          {pro ? t.accomp.submit : t.uiMode.buttons.accomp}
        </button>
        {mix && <span className={`small-text${room <= 0 ? " error" : " muted"}`}>{t.addTrack.room(Math.max(0, room))}</span>}
      </div>
      {note && <p className="small-text">{note}</p>}
      {err && <p className="error small-text">{err}</p>}
      {pending.length > 0 && (
        <ul className="small-text">
          {pending.map((p) => (
            <li key={p.job}>
              {t.accomp.pending}：{p.name}
            </li>
          ))}
        </ul>
      )}
      {results.length > 0 && mix && (
        <>
          <p className="small-text">{t.accomp.results}</p>
          <div className="perform-scroll">
            <table className="small-text mono perform-results">
              <thead>
                <tr>
                  <th>{t.accomp.colTracks}</th>
                  <th>{t.accomp.colMethod}</th>
                  <th>{t.accomp.colClasses}</th>
                  <th>{t.accomp.colBpm}</th>
                  <th>{t.accomp.colBpmDiff}</th>
                  <th>{t.accomp.colLength}</th>
                  <th>{t.accomp.colLag}</th>
                  <th>{t.accomp.colShares}</th>
                </tr>
              </thead>
              <tbody>
                {results.map(([tis, m]) => (
                  <tr key={tis.join(",")} title={m.silent.length ? t.accomp.silent(stemNames(m.silent)) : undefined}>
                    <td>{m.placed.length ? tis.map((ti) => mix.tracks[ti]?.name || ti + 1).join("、") : `${tis.map((ti) => mix.tracks[ti]?.name || ti + 1).join("、")}（${t.accomp.full}）`}</td>
                    <td>{t.accomp.methods[m.method]}</td>
                    <td>{m.classes.map((c) => t.addTrack.instruments[c] ?? c).join("、")}</td>
                    <td>
                      {fmt(m.bpm)}（{fmt(m.source_bpm)}）
                    </td>
                    <td>{m.bpm_diff == null ? "—" : `${m.bpm_diff.toFixed(1)}${t.addTrack.pass(!!m.bpm_ok)}`}</td>
                    <td>
                      {t.addTrack.secs(m.length_diff_s)}
                      {t.addTrack.pass(m.length_ok)}
                    </td>
                    <td>{m.lag_s == null ? "—" : t.addTrack.secs(m.lag_s)}</td>
                    <td>{m.stem_shares.length ? m.stem_shares.map(([n, x]) => `${t.stems.names[n] ?? n} ${(x * 100).toFixed(1)}%`).join("、") : "—"}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </>
      )}
      <p className="muted small-text">{t.accomp.hint}</p>
    </div>
  );
}
