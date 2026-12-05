import { check, type Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import { useState } from "react";
import { t } from "./i18n";

export type { Update };

const AUTO_KEY = "nusic.autoUpdateCheck";
export const autoCheckEnabled = () => localStorage.getItem(AUTO_KEY) !== "0";
export const setAutoCheck = (on: boolean) => localStorage.setItem(AUTO_KEY, on ? "1" : "0");

/** Ask GitHub Releases for a newer signed build. `null` = already the newest. */
export const findUpdate = (): Promise<Update | null> => check();

const mb = (b: number) => `${(b / 1024 ** 2).toFixed(1)} MB`;

/** Banner for an available update: notes, download progress, install and restart. */
export function UpdateBanner({ update, current, running, onDismiss }: { update: Update; current: string; running: number; onDismiss: () => void }) {
  const [progress, setProgress] = useState<{ done: number; total: number | null } | null>(null);
  const [error, setError] = useState("");

  const install = async () => {
    // The installer closes the app, which stops the worker mid-generation.
    if (running > 0 && !window.confirm(t.update.confirmRunning(running))) return;
    setError("");
    setProgress({ done: 0, total: null });
    try {
      let done = 0;
      let total: number | null = null;
      await update.downloadAndInstall((ev) => {
        if (ev.event === "Started") total = ev.data.contentLength ?? null;
        if (ev.event === "Progress") done += ev.data.chunkLength;
        setProgress({ done, total });
      });
      await relaunch();
    } catch (e) {
      setProgress(null);
      setError(`${t.update.failed} ${String(e)}`);
    }
  };

  return (
    <section className="update-banner" role="status">
      <div className="row">
        <strong>{t.update.available(update.version, current)}</strong>
        {update.date && <span className="muted small-text">{update.date.slice(0, 10)}</span>}
        <span className="spacer" />
        {progress ? (
          <span className="small-text">{progress.total ? `${mb(progress.done)} / ${mb(progress.total)}` : mb(progress.done)}</span>
        ) : (
          <>
            <button className="primary" onClick={install}>
              {t.update.install}
            </button>
            <button className="quiet" onClick={onDismiss}>
              {t.update.later}
            </button>
          </>
        )}
      </div>
      {progress?.total ? (
        <div className="bar">
          <div style={{ width: `${Math.min(100, (progress.done / progress.total) * 100)}%` }} />
        </div>
      ) : null}
      {update.body && (
        <details>
          <summary className="small-text">{t.update.notes}</summary>
          <pre>{update.body}</pre>
        </details>
      )}
      {error && <p className="error small-text">{error}</p>}
    </section>
  );
}

/** Settings card: current version, automatic check switch, manual check. */
export function UpdateSection({ current, onFound }: { current: string; onFound: (u: Update) => void }) {
  const [auto, setAuto] = useState(autoCheckEnabled());
  const [note, setNote] = useState("");
  const run = async () => {
    setNote(t.update.checking);
    try {
      const u = await findUpdate();
      if (u) {
        onFound(u);
        setNote(t.update.available(u.version, current));
      } else {
        setNote(t.update.upToDate);
      }
    } catch (e) {
      setNote(`${t.update.checkFailed} ${String(e)}`);
    }
  };
  return (
    <section className="card">
      <h2>{t.update.title}</h2>
      <p className="small-text">
        {t.version} {current}
      </p>
      <label className="check">
        <input
          type="checkbox"
          checked={auto}
          onChange={(e) => {
            setAuto(e.target.checked);
            setAutoCheck(e.target.checked);
          }}
        />
        {t.update.auto}
      </label>
      <div className="row">
        <button onClick={run}>{t.update.check}</button>
        {note && <span className="muted small-text">{note}</span>}
      </div>
    </section>
  );
}
