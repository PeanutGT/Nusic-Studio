import { useCallback, useEffect, useState } from "react";
import { t } from "./i18n";
import { errorText, type VersionInfo } from "./types";

/**
 * Saved versions of a mix or of an edit list (E5). The parent supplies the calls; restoring
 * first saves the current state as an automatic version, then hands the version to the parent,
 * which applies it as a normal change (so undo works too).
 */
export default function Versions({
  load,
  save,
  restore,
  remove,
  summary,
  disabled,
  reloadKey,
}: {
  load: () => Promise<VersionInfo[]>;
  save: (label: string, auto: boolean) => Promise<unknown>;
  restore: (n: number) => Promise<void>;
  remove: (n: number) => Promise<unknown>;
  summary: (v: VersionInfo) => string;
  disabled?: boolean;
  /** Changes when the thing being versioned changes (another mix, variant...). */
  reloadKey: string;
}) {
  const [list, setList] = useState<VersionInfo[] | null>(null);
  const [label, setLabel] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");

  const refresh = useCallback(async () => {
    try {
      setList(await load());
    } catch (e) {
      setErr(errorText(e));
    }
  }, [load]);
  useEffect(() => {
    setList(null);
    setErr("");
    refresh();
  }, [reloadKey]); // eslint-disable-line react-hooks/exhaustive-deps

  const run = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    setErr("");
    try {
      await fn();
      await refresh();
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="versions">
      <div className="row tools">
        <span className="field grow">
          <label className="sr-only" htmlFor={`ver-label-${reloadKey}`}>
            {t.versions.label}
          </label>
          <input
            id={`ver-label-${reloadKey}`}
            placeholder={t.versions.label}
            maxLength={80}
            value={label}
            onChange={(e) => setLabel(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && !disabled && !busy && run(() => save(label, false)).then(() => setLabel(""))}
          />
        </span>
        <button disabled={disabled || busy} onClick={() => run(() => save(label, false)).then(() => setLabel(""))}>
          {t.versions.save}
        </button>
      </div>
      {list && list.length === 0 && <p className="muted small-text">{t.versions.none}</p>}
      {list && list.length > 0 && (
        <ul className="version-list small-text">
          {list.map((v) => (
            <li key={v.n}>
              <span className="mono muted">#{v.n}</span>
              <span className="grow">
                {v.label || <span className="muted">{t.versions.unnamed}</span>}
                {v.auto && <span className="chip">{t.versions.auto}</span>}
              </span>
              <span className="muted mono">{v.saved_at.replace("T", " ")}</span>
              <span className="muted">{summary(v)}</span>
              <button
                disabled={disabled || busy}
                onClick={() => run(async () => (await save(t.versions.autoLabel(v.n), true), await restore(v.n)))}
              >
                {t.versions.restore}
              </button>
              <button className="link" disabled={busy} onClick={() => window.confirm(t.versions.deleteConfirm(v.n)) && run(() => remove(v.n))}>
                {t.versions.remove}
              </button>
            </li>
          ))}
        </ul>
      )}
      {err && <p className="error small-text">{err}</p>}
      <p className="muted small-text">{t.versions.hint}</p>
    </div>
  );
}
