import { invoke } from "@tauri-apps/api/core";
import { useState } from "react";
import { fmtTime } from "./editText";
import { t } from "./i18n";
import { Pro, useMode } from "./mode";
import { errorText, type EditOp, type Take } from "./types";

/** Rust `aiedit::MIN_REPAINT_SECONDS`. */
export const MIN_REPAINT = 1;

/**
 * AI edit (E5): queue a repaint of the selected range, or a cover of the whole variant, as a new
 * take. The source is the variant with its edit list applied (what the editor plays).
 */
export default function AiEdit({
  take,
  variant,
  ops,
  sel,
  disabled,
}: {
  take: Take;
  variant: number;
  ops: EditOp[];
  sel: [number, number] | null;
  disabled: boolean;
}) {
  const [task, setTask] = useState<"repaint" | "cover">("repaint");
  const [caption, setCaption] = useState("");
  const [strength, setStrength] = useState(0.5);
  const [variants, setVariants] = useState(1);
  const [busy, setBusy] = useState(false);
  const [note, setNote] = useState("");
  const [err, setErr] = useState("");
  // H1: beginner mode hides strength and variant count; a new job then uses the defaults.
  const { pro } = useMode();

  const selOk = !!sel && sel[1] - sel[0] >= MIN_REPAINT;
  const can = !disabled && !busy && (task === "cover" || selOk);

  const submit = async () => {
    setBusy(true);
    setErr("");
    setNote("");
    try {
      const id = await invoke<string>("enqueue_ai_edit", {
        input: {
          id: take.id,
          variant,
          ops,
          task,
          start: task === "repaint" ? sel?.[0] : null,
          end: task === "repaint" ? sel?.[1] : null,
          caption: caption.trim() || null,
          strength: task === "cover" ? (pro ? strength : 0.5) : null,
          variants: pro ? variants : 1,
        },
      });
      setNote(t.ai.queued(id));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="ai-edit">
      <div className="chips" role="group" aria-label={t.ai.title}>
        {(["repaint", "cover"] as const).map((k) => (
          <button key={k} className={`chip${task === k ? " on" : ""}`} aria-pressed={task === k} onClick={() => setTask(k)}>
            {t.ai[k]}
          </button>
        ))}
      </div>
      {task === "repaint" && (
        <p className={`small-text${selOk ? "" : " muted"}`}>
          {selOk && sel ? t.ai.range(fmtTime(sel[0]), fmtTime(sel[1]), sel[1] - sel[0]) : t.ai.needSel(MIN_REPAINT)}
        </p>
      )}
      <label className="field col">
        <span className="small-text">{t.ai.caption}</span>
        <textarea rows={2} maxLength={1000} placeholder={take.caption ?? ""} value={caption} onChange={(e) => setCaption(e.target.value)} />
        <span className="muted small-text">{t.ai.captionHint}</span>
      </label>
      {task === "cover" && pro && (
        <label className="field col">
          <span className="small-text mono">{t.ai.strength(strength)}</span>
          <input type="range" min={0.1} max={1} step={0.05} value={strength} onChange={(e) => setStrength(Number(e.target.value))} />
          <span className="muted small-text">{t.ai.strengthHint}</span>
        </label>
      )}
      <div className="row tools">
        <Pro>
        <label className="field">
          <span>{t.ai.variants}</span>
          <select value={variants} onChange={(e) => setVariants(Number(e.target.value))}>
            <option value={1}>1</option>
            <option value={2}>2</option>
          </select>
        </label>
        </Pro>
        <button className="primary" disabled={!can} onClick={submit}>
          {pro ? t.ai.submit : task === "repaint" ? t.uiMode.buttons.repaint : t.uiMode.buttons.cover}
        </button>
      </div>
      {note && <p className="small-text">{note}</p>}
      {err && <p className="error small-text">{err}</p>}
      <p className="muted small-text">{t.ai.hint}</p>
    </div>
  );
}
