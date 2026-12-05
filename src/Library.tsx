import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";
import Editor from "./Editor";
import { t } from "./i18n";
import Issues from "./Issues";
import { errorText, type EditOp, type LoudnessPreset, type Take } from "./types";

type Editing = { id: string; variant: number; ops: EditOp[] };

/** Pick a variant and a loudness target, run the take's post-processing workflow, export.
 *  When the editor is open on the same variant, its edit list is rendered into the export. */
function Export({
  take,
  presets,
  editing,
  onDone,
}: {
  take: Take;
  presets: LoudnessPreset[];
  editing: Editing | null;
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
        input: { variant, loudness: loudness || null, edits },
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
  onTrash,
  onChanged,
}: {
  takes: Take[];
  presets: LoudnessPreset[];
  onTrash: (id: string) => void;
  onChanged: () => void;
}) {
  const [open, setOpen] = useState<string | null>(null);
  const [editing, setEditing] = useState<Editing | null>(null);
  const toggle = (id: string) => {
    setEditing(null);
    setOpen((cur) => (cur === id ? null : id));
  };
  return (
    <section className="card">
      <h2>{t.libraryTitle}</h2>
      {takes.length === 0 && <p className="muted">{t.libraryEmpty}</p>}
      <ul className="takes">
        {takes.map((k) => (
          <li key={k.id}>
            <div>
              <strong>{k.title}</strong>{" "}
              <span className="muted small-text">
                {[k.created?.replace("T", " "), k.quality && (t.qualityNames[k.quality] ?? k.quality), k.bpm && `${k.bpm} BPM`, k.key]
                  .filter(Boolean)
                  .join(" · ")}
              </span>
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
                onClose={() => toggle(k.id)}
                onState={(variant, ops) => setEditing({ id: k.id, variant, ops })}
              />
            )}
            <Export take={k} presets={presets} editing={editing?.id === k.id ? editing : null} onDone={onChanged} />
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
