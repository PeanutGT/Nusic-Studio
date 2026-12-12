import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { t } from "./i18n";
import { Pro, useMode } from "./mode";
import { errorText, type EditOp, type Mix, type StemsStatus, type Take } from "./types";

/** Variant order of a separation; htdemucs_6s adds guitar and piano. */
const STEMS = ["drums", "bass", "other", "vocals"];
const STEMS_6 = [...STEMS, "guitar", "piano"];

/** Stem separation (E5): install the add-on, separate the variant being edited, open the stems in a mix. */
export default function Stems({
  take,
  variant,
  ops,
  disabled,
  onDone,
}: {
  take: Take;
  variant: number;
  ops: EditOp[];
  disabled: boolean;
  /** A new take exists: the library should reload. */
  onDone?: () => void;
}) {
  const [st, setSt] = useState<StemsStatus | null>(null);
  const [model, setModel] = useState("htdemucs");
  const [device, setDevice] = useState("auto");
  const [err, setErr] = useState("");
  // H1: beginner mode hides the model and device; a new job then uses the defaults.
  const { pro } = useMode();
  const [note, setNote] = useState("");

  const poll = useCallback(async () => {
    try {
      setSt(await invoke<StemsStatus>("stems_status"));
    } catch (e) {
      setErr(errorText(e));
    }
  }, []);
  useEffect(() => {
    poll();
  }, [poll]);
  const active = st?.state === "running" || st?.state === "installing";
  const doneId = st?.state === "done" ? st.take_id : null;
  useEffect(() => {
    if (doneId) onDone?.();
  }, [doneId]); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    if (!active) return;
    const timer = window.setInterval(poll, 700);
    return () => window.clearInterval(timer);
  }, [active, poll]);

  const call = async (cmd: string, args?: Record<string, unknown>) => {
    setErr("");
    setNote("");
    try {
      await invoke(cmd, args);
    } catch (e) {
      setErr(errorText(e));
    }
    poll();
  };

  /** A new mix with one track per stem, each playing the whole stem from 0. */
  const toMix = async (id: string) => {
    try {
      const mix: Mix = {
        id: "",
        name: t.stems.from(take.title, variant),
        master: null,
        tracks: (st?.model === "htdemucs_6s" ? STEMS_6 : STEMS).map((s, i) => ({
          name: t.stems.names[s],
          gain_db: 0,
          pan: 0,
          mute: false,
          solo: false,
          clips: [{ take: id, variant: i + 1, start: 0, offset: 0, length: null, gain_db: 0, fade_in: 0, fade_out: 0 }],
        })),
      };
      const saved = await invoke<Mix>("mix_save", { mix });
      setNote(t.stems.mixMade(saved.name));
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const mine = st?.source === take.id;
  const pct = Math.round((st?.pct ?? 0) * 100);

  if (!st) return null;
  return (
    <div className="stems">
      {!st.installed && st.state !== "installing" ? (
        <>
          <p className="small-text">{t.stems.notInstalled}</p>
          <button disabled={disabled} onClick={() => call("stems_install")}>
            {t.stems.install}
          </button>
        </>
      ) : (
        <div className="row tools">
          <Pro>
          <label className="field">
            <span>{t.stems.model}</span>
            <select value={model} onChange={(e) => setModel(e.target.value)} disabled={active}>
              {Object.entries(t.stems.models).map(([k, v]) => (
                <option key={k} value={k}>
                  {v}
                </option>
              ))}
            </select>
          </label>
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
            <button onClick={() => call("stems_cancel")}>{t.stems.cancel}</button>
          ) : (
            <button className="primary" disabled={disabled || !st.installed} onClick={() => call("stems_start", { input: { id: take.id, variant, ops, model: pro ? model : "htdemucs", device: pro ? device : "auto" } })}>
              {pro ? t.stems.start : t.uiMode.buttons.stems}
            </button>
          )}
        </div>
      )}
      {active && (
        <p className="small-text mono" aria-live="polite">
          {mine || st.state === "installing" ? `${t.stems.phase[st.phase] ?? st.phase} ${st.state === "running" ? `${pct}%` : ""}` : t.stems.busyOther}
        </p>
      )}
      {active && st.state === "running" && <progress max={100} value={pct} />}
      {mine && st.state === "done" && st.take_id && (
        <p className="small-text">
          {t.stems.done(st.elapsed_s, st.device)}{" "}
          <button className="link" onClick={() => toMix(st.take_id!)}>
            {t.stems.toMix}
          </button>
        </p>
      )}
      {st.state === "failed" && (
        <details className="small-text error">
          <summary>
            {t.stems.failed}
            {st.error}
          </summary>
          <pre className="log">{st.log.join("\n")}</pre>
        </details>
      )}
      {st.state === "cancelled" && <p className="muted small-text">{t.stems.cancelled}</p>}
      {note && <p className="small-text">{note}</p>}
      {err && <p className="error small-text">{err}</p>}
      <p className="muted small-text">{t.stems.hint}</p>
    </div>
  );
}
