import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import Editor from "./Editor";
import { fmtTime } from "./editText";
import { t } from "./i18n";
import { Explain } from "./mode";
import Issues from "./Issues";
import { masterLabel } from "./Master";
import { errorText, type EditOp, type LoudnessPreset, type TonePreset, type MasterSel, type Take } from "./types";

type Editing = { id: string; variant: number; ops: EditOp[] };

/** Pick a variant and a loudness target, run the take's post-processing workflow, export.
 *  When the editor is open on the same variant, its edit list is rendered into the export.
 *  A one-click master picked in the editor (E2) replaces the loudness choice here. */
function Export({
  take,
  presets,
  editing,
  master,
  onDone,
}: {
  take: Take;
  presets: LoudnessPreset[];
  editing: Editing | null;
  master: MasterSel | null;
  onDone: () => void;
}) {
  const [variant, setVariant] = useState<number>(take.picked ?? take.checks[0]?.index ?? 1);
  const [loudness, setLoudness] = useState("");
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const edits = editing && editing.variant === variant && editing.ops.length > 0 ? editing.ops : null;
  const run = async () => {
    setBusy(true);
    setNote("");
    try {
      const rec = await invoke<{ files: string[] }>("finalize_take", {
        id: take.id,
        input: master
          ? { variant, loudness: master.loudness || null, style: master.style, edits }
          : { variant, loudness: loudness || null, edits },
      });
      setNote(t.exportDone(rec.files.join("、")));
      onDone();
    } catch (e) {
      setNote(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="row export">
      {take.checks.length > 1 && (
        <select value={variant} onChange={(e) => setVariant(Number(e.target.value))}>
          {take.checks.map((c) => (
            <option key={c.index} value={c.index}>
              {t.variant(c.index)}
            </option>
          ))}
        </select>
      )}
      {master ? (
        <span className="small-text">{t.editsInExportMaster(masterLabel(master, presets))}</span>
      ) : (
        <label className="small">
          {t.loudness}{" "}
          <select value={loudness} onChange={(e) => setLoudness(e.target.value)}>
            <option value="">{t.loudnessWorkflow}</option>
            {presets.map((p) => (
              <option key={p.id} value={p.id}>
                {`${p.label ?? p.id}（${p.lufs} LUFS）`}
              </option>
            ))}
          </select>
        </label>
      )}
      <button onClick={run} disabled={busy}>
        {busy ? t.exporting : t.exportButton}
      </button>
      {edits && <span className="muted small-text">{t.editsInExport(edits.length)}</span>}
      {note && <span className="small-text">{note}</span>}
    </div>
  );
}

/** Finished takes, newest first, with the automatic check, the editor (one take at a time) and exports. */
export default function Library({
  takes,
  presets,
  tones,
  focus,
  onTrash,
  onChanged,
}: {
  takes: Take[];
  presets: LoudnessPreset[];
  tones: TonePreset[];
  /** A take to open and scroll to (from the queue dock). */
  focus: { id: string } | null;
  onTrash: (id: string) => void;
  onChanged: () => void;
}) {
  const [open, setOpen] = useState<string | null>(null);
  const [editing, setEditing] = useState<Editing | null>(null);
  /** One-click master per take, kept while the app is open (closing the editor keeps it for the export). */
  const [masters, setMasters] = useState<Record<string, MasterSel>>({});
  const [query, setQuery] = useState("");
  const [favOnly, setFavOnly] = useState(false);
  const list = useRef<HTMLUListElement>(null);
  const toggle = (id: string) => {
    setEditing(null);
    setOpen((cur) => (cur === id ? null : id));
  };
  useEffect(() => {
    if (!focus) return;
    setQuery("");
    setFavOnly(false);
    setEditing(null);
    setOpen(focus.id);
    window.setTimeout(() => list.current?.querySelector(`[data-take="${CSS.escape(focus.id)}"]`)?.scrollIntoView({ block: "start" }), 50);
  }, [focus]);
  const favorite = async (k: Take) => {
    await invoke("annotate_take", { id: k.id, fields: { favorite: !k.favorite } }).catch(() => {});
    onChanged();
  };
  const q = query.trim().toLowerCase();
  const shown = takes.filter(
    (k) =>
      (!favOnly || k.favorite) &&
      (!q || [k.title, k.style, k.key, ...(k.moods ?? [])].some((x) => x && String(x).toLowerCase().includes(q))),
  );
  return (
    <section className="card">
      <h2>{t.libraryTitle}</h2>
      <Explain text={t.uiMode.explain.library} />
      {takes.length > 0 && (
        <div className="row">
          <input
            className="grow"
            type="search"
            value={query}
            placeholder={t.searchPlaceholder}
            aria-label={t.search}
            onChange={(e) => setQuery(e.target.value)}
          />
          <button className={favOnly ? "chip on" : "chip"} aria-pressed={favOnly} onClick={() => setFavOnly(!favOnly)}>
            {t.favOnly}
          </button>
        </div>
      )}
      {takes.length === 0 && <p className="muted">{t.libraryEmpty}</p>}
      {takes.length > 0 && shown.length === 0 && <p className="muted">{t.noMatch}</p>}
      <ul className="takes" ref={list}>
        {shown.map((k) => (
          <li key={k.id} data-take={k.id} className={focus?.id === k.id ? "focused" : undefined}>
            <div>
              <button
                className="star"
                aria-pressed={k.favorite}
                aria-label={k.favorite ? t.unfavorite : t.favorite}
                title={k.favorite ? t.unfavorite : t.favorite}
                onClick={() => favorite(k)}
              >
                {k.favorite ? "★" : "☆"}
              </button>{" "}
              <strong>{k.title}</strong>{" "}
              <span className="muted small-text">
                {[k.created?.replace("T", " "), k.quality && (t.qualityNames[k.quality] ?? k.quality), k.bpm && `${k.bpm} BPM`, k.key]
                  .filter(Boolean)
                  .join(" · ")}
              </span>
              {(k.task?.type === "repaint" || k.task?.type === "cover") && (
                <span className="chip small-text ai-source">
                  {k.task.type === "repaint"
                    ? t.ai.fromRepaint(k.task.source.title, k.task.source.variant, fmtTime(k.task.start ?? 0), fmtTime(k.task.end ?? 0))
                    : t.ai.fromCover(k.task.source.title, k.task.source.variant, k.task.strength ?? 0.5)}
                </span>
              )}
              {k.task?.type === "stems" && <span className="chip small-text ai-source">{t.stems.from(k.task.source.title, k.task.source.variant)}</span>}
              {k.task?.type === "record" && <span className="chip small-text ai-source">{t.rec.from(k.task.device)}</span>}
            </div>
            <code className="small-text">{k.dir}</code>
            <ul className="variants small-text">
              {k.checks.map((c) => (
                <li key={c.index}>
                  {c.file} <Issues issues={c.qc} />
                </li>
              ))}
            </ul>
            {k.exports.length > 0 && (
              <ul className="variants small-text">
                {k.exports.map((x) => (
                  <li key={x.base}>
                    {x.files.join("、")} <span className="muted">{t.exportLine(x.lufs, x.true_peak_db)}</span>{" "}
                    <Issues issues={x.issues} />
                    {[...x.warnings, ...x.qc].map((w, n) => (
                      <div key={n} className="muted">
                        {w}
                      </div>
                    ))}
                  </li>
                ))}
              </ul>
            )}
            {open === k.id && (
              <Editor
                key={k.id}
                take={k}
                presets={presets}
                tones={tones}
                master={masters[k.id] ?? null}
                onMaster={(m) =>
                  setMasters(({ [k.id]: _, ...rest }) => (m ? { ...rest, [k.id]: m } : rest))
                }
                onClose={() => toggle(k.id)}
                onState={(variant, ops) => setEditing({ id: k.id, variant, ops })}
                onTakesChanged={onChanged}
              />
            )}
            <Export
              take={k}
              presets={presets}
              editing={editing?.id === k.id ? editing : null}
              master={masters[k.id] ?? null}
              onDone={onChanged}
            />
            <div className="row take-actions">
              <button onClick={() => toggle(k.id)} aria-expanded={open === k.id}>
                {open === k.id ? t.editClose : t.editOpen}
              </button>
              <button className="link" onClick={() => onTrash(k.id)}>
                {t.trash}
              </button>
            </div>
          </li>
        ))}
      </ul>
    </section>
  );
}
