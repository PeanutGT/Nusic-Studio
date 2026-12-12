import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { fmtTime, opText } from "./editText";
import { t } from "./i18n";
import { Explain, Pro } from "./mode";
import Issues from "./Issues";
import { errorText, type EditOp, type LoudnessPreset, type MasterSel, type MasterView } from "./types";

/** Short name of a master choice, for the export row. */
export function masterLabel(sel: MasterSel, presets: LoudnessPreset[]): string {
  const p = presets.find((x) => x.id === sel.loudness);
  const name = p ? t.master.preset(p.label ?? p.id, p.lufs) : t.master.workflow;
  return `${name} · ${t.master.styleName[sel.style]}`;
}

/** Master the current edit of one variant whenever the choice or the edits change; stale replies are dropped. */
export function useMaster(id: string, variant: number, ops: EditOp[], sel: MasterSel | null) {
  const [view, setView] = useState<MasterView | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const req = useRef(0);
  useEffect(() => {
    const n = ++req.current;
    setErr("");
    if (!sel) {
      setView(null);
      setBusy(false);
      return;
    }
    setBusy(true);
    invoke<MasterView>("master_preview", { id, input: { variant, ops, loudness: sel.loudness || null, style: sel.style } })
      .then((v) => n === req.current && setView(v))
      .catch((e) => n === req.current && (setView(null), setErr(errorText(e))))
      .finally(() => n === req.current && setBusy(false));
  }, [id, variant, ops, sel]);
  return { view, busy, err };
}

const num = (v: number | null | undefined) => (v == null ? "—" : v.toFixed(1));

/** Pick a preset (and, under advanced, the style), compare before/after, apply suggested fixes. */
export default function MasterPanel({
  presets,
  sel,
  onSel,
  view,
  busy,
  err,
  listen,
  onListen,
  onFix,
  disabled,
}: {
  presets: LoudnessPreset[];
  sel: MasterSel | null;
  onSel: (s: MasterSel | null) => void;
  view: MasterView | null;
  busy: boolean;
  err: string;
  listen: "edit" | "master";
  onListen: (l: "edit" | "master") => void;
  onFix: (ops: EditOp[]) => void;
  disabled: boolean;
}) {
  const style = sel?.style ?? "natural";
  const choose = (loudness: string | null) => onSel(loudness === null ? null : { loudness, style });
  const chip = (key: string, label: string, on: boolean, loudness: string | null) => (
    <button key={key} className={`chip${on ? " on" : ""}`} aria-pressed={on} disabled={disabled} onClick={() => choose(loudness)}>
      {label}
    </button>
  );
  const a = view?.after;
  const b = view?.before;
  const target = view?.target_lufs ?? null;
  const ceiling = view?.ceiling_db ?? null;
  const short = a?.lufs != null && target != null && ceiling != null && target - a.lufs > 0.5;
  const tpOver = a?.true_peak_db != null && ceiling != null && a.true_peak_db > ceiling + 0.2;

  return (
    <div className="master">
      <h4>{t.master.title}</h4>
      <Explain text={t.uiMode.explain.master} />
      <div className="chips" role="group" aria-label={t.master.title}>
        {chip("off", t.master.off, !sel, null)}
        {chip("wf", t.master.workflow, sel?.loudness === "", "")}
        {presets.map((p) => chip(p.id, t.master.preset(p.label ?? p.id, p.lufs), sel?.loudness === p.id, p.id))}
      </div>
      <Pro>
      <details>
        <summary>{t.master.advanced}</summary>
        <label className="check">
          <input
            type="checkbox"
            checked={style === "punch"}
            disabled={disabled || !sel}
            onChange={(e) => sel && onSel({ ...sel, style: e.target.checked ? "punch" : "natural" })}
          />
          {t.master.punch}
        </label>
        <p className="muted small-text">{t.master.natural}</p>
      </details>
      </Pro>

      {sel && (
        <div className="row">
          <span className="muted small-text">{t.master.listen}</span>
          <div className="chips" role="group" aria-label={t.master.listen}>
            {(["edit", "master"] as const).map((l) => (
              <button
                key={l}
                className={`chip${listen === l ? " on" : ""}`}
                aria-pressed={listen === l}
                disabled={l === "master" && !view}
                onClick={() => onListen(l)}
              >
                {l === "edit" ? t.master.listenEdit : t.master.listenMaster}
              </button>
            ))}
          </div>
          {busy && <span className="muted small-text">{t.master.working}</span>}
        </div>
      )}

      {sel && a && b && (
        <>
          <div className="table-wrap">
            <table className="plain master-table">
              <thead>
                <tr>
                  <th />
                  <th>{t.master.colBefore}</th>
                  <th>{t.master.colAfter}</th>
                  <th>{t.master.colTarget}</th>
                </tr>
              </thead>
              <tbody className="mono">
                <tr>
                  <th>{t.master.rowLufs}</th>
                  <td>{num(b.lufs)}</td>
                  <td>{num(a.lufs)}</td>
                  <td>{num(target)}</td>
                </tr>
                <tr>
                  <th>{t.master.rowTp}</th>
                  <td>{num(b.true_peak_db)}</td>
                  <td>{num(a.true_peak_db)}</td>
                  <td>{ceiling == null ? "—" : t.master.ceiling(ceiling)}</td>
                </tr>
                <tr>
                  <th>{t.master.rowLra}</th>
                  <td>{num(b.lra)}</td>
                  <td>{num(a.lra)}</td>
                  <td />
                </tr>
                <tr>
                  <th>{t.master.rowLength}</th>
                  <td>{fmtTime(b.duration)}</td>
                  <td>{fmtTime(a.duration)}</td>
                  <td />
                </tr>
                <tr>
                  <th>{t.master.rowCheck}</th>
                  <td>
                    <Issues issues={b.issues} />
                  </td>
                  <td>
                    <Issues issues={a.issues} />
                  </td>
                  <td />
                </tr>
              </tbody>
            </table>
          </div>
          <div className="chips small-text">
            {view.master && <span className="muted">{t.master.gain(view.master.gain_db)}</span>}
            {view.master?.style === "punch" && (
              <span className="muted">{t.master.dynamics(view.master.compression_db, view.master.limiting_db)}</span>
            )}
            {short && <span className="chip warn">{t.master.short(a.lufs!, target!, ceiling!)}</span>}
            {tpOver && <span className="chip warn">{t.master.tpOver(a.true_peak_db!, ceiling!)}</span>}
          </div>

          <h5>{t.master.fixesTitle}</h5>
          {view.fixes.length === 0 ? (
            <p className="muted small-text">{t.master.noFixes}</p>
          ) : (
            <ul className="fixes small-text">
              {view.fixes.map((f, n) => (
                <li key={n}>
                  <span>
                    {t.master.fix[f.code]?.(f) ?? f.code} → {f.ops.map(opText).join("、")}
                  </span>{" "}
                  <button disabled={disabled} onClick={() => onFix(f.ops)}>
                    {t.apply}
                  </button>
                </li>
              ))}
              {view.fixes.length > 1 && (
                <li>
                  <button disabled={disabled} onClick={() => onFix(view.fix_all)}>
                    {t.master.fixAll(view.fixes.length)}
                  </button>
                </li>
              )}
            </ul>
          )}
        </>
      )}
      {err && <p className="error small-text">{err}</p>}
    </div>
  );
}
