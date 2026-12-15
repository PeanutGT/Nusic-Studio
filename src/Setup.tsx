import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { t } from "./i18n";
import { ModePicker } from "./mode";
import { errorText, type EngineError } from "./types";

type Gpu = { name: string; total_gb: number; used_gb: number };
type FolderInfo = {
  dir: string;
  exists: boolean;
  has_files: boolean;
  is_ace: boolean;
  has_python: boolean;
  installed_models: string[];
  missing_models: string[];
  disk_free_gb: number | null;
};
export type SetupCheck = {
  check: { gpu: Gpu | null; default_ace_dir: string; found: string[]; need_disk_gb: number; ace_ref: string };
  engine_ready: boolean;
  settings: { ace_step_dir: string; workspace_dir: string };
  current: FolderInfo | null;
};
type StepState = "pending" | "running" | "done" | "skipped" | "failed";
type StepView = { id: string; state: StepState; detail: string; bytes: number | null; total: number | null };
export type SetupView = {
  running: boolean;
  ok: boolean;
  ace_dir: string;
  steps: StepView[];
  error: EngineError | null;
  verify: { torch: string; cuda: boolean; device: string | null; vram_gb: number | null } | null;
  log: string[];
};
type Mode = "install" | "existing";

const gb = (b: number) => (b >= 1024 ** 3 ? `${(b / 1024 ** 3).toFixed(2)} GB` : `${(b / 1024 ** 2).toFixed(1)} MB`);
const MARK: Record<StepState, string> = { pending: "○", running: "●", done: "✓", skipped: "–", failed: "✕" };

/** First-run wizard: pick install or an existing ACE-Step folder, then follow the steps. */
export default function Setup({ onDone, onSkip }: { onDone: () => void; onSkip: () => void }) {
  const [check, setCheck] = useState<SetupCheck | null>(null);
  const [mode, setMode] = useState<Mode>("install");
  const [dir, setDir] = useState("");
  const [ws, setWs] = useState("");
  const [source, setSource] = useState("auto");
  const [folder, setFolder] = useState<FolderInfo | null>(null);
  const [view, setView] = useState<SetupView | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    invoke<SetupCheck>("setup_check").then((c) => {
      setCheck(c);
      setWs(c.settings.workspace_dir);
      const existing = c.current?.is_ace ? c.current.dir : c.check.found.find((f) => f !== c.check.default_ace_dir);
      if (existing) {
        setMode("existing");
        setDir(existing);
      } else {
        setDir(c.check.default_ace_dir);
      }
    }, (e) => setError(errorText(e)));
    invoke<SetupView>("setup_status").then((v) => (v.running ? setView(v) : undefined), () => {});
    const un = listen<SetupView>("setup-status", (e) => setView(e.payload));
    return () => {
      un.then((f) => f());
    };
  }, []);

  // Look at the chosen folder (debounced while typing).
  useEffect(() => {
    if (!dir.trim() || !ws.trim()) return setFolder(null);
    const id = window.setTimeout(() => {
      invoke<FolderInfo>("setup_inspect", { dir: dir.trim(), workspaceDir: ws.trim() }).then(setFolder, () => setFolder(null));
    }, 300);
    return () => window.clearTimeout(id);
  }, [dir, ws]);

  const browse = async (set: (v: string) => void, current: string) => {
    const picked = await open({ directory: true, defaultPath: current || undefined }).catch(() => null);
    if (typeof picked === "string") set(picked);
  };

  const start = () => {
    setError("");
    invoke("setup_start", { request: { mode, ace_dir: dir.trim(), workspace_dir: ws.trim(), download_source: source } }).catch((e) =>
      setError(errorText(e)),
    );
  };

  if (!check) {
    return (
      <main className="shell setup">
        <p className="muted">{error || t.loading}</p>
      </main>
    );
  }

  if (view && (view.running || view.ok || view.error)) {
    return <Progress view={view} onRetry={start} onBack={() => setView(null)} onDone={onDone} onSkip={onSkip} />;
  }

  const gpu = check.check.gpu;
  const need = check.check.need_disk_gb;
  const blocked =
    !dir.trim() || !ws.trim() || (mode === "existing" ? folder !== null && !folder.is_ace : folder !== null && folder.has_files && !folder.is_ace);

  return (
    <main className="shell setup">
      <h1>{t.setup.title}</h1>
      <p className="tagline">{t.setup.intro}</p>

      <section className="card gpu-card">
        {gpu ? (
          <>
            <p>{t.setup.gpu(gpu.name, gpu.total_gb)}</p>
            {gpu.total_gb < 3.9 && <p className="error">{t.setup.gpuLow(gpu.total_gb)}</p>}
          </>
        ) : (
          <p className="error">{t.setup.gpuNone}</p>
        )}
      </section>

      <section className="card">
        <h2>{t.uiMode.title}</h2>
        <ModePicker />
        <p className="muted small-text">{t.uiMode.setupNote}</p>
      </section>

      <section className="card">
        <div className="modes" role="radiogroup">
          {(["install", "existing"] as Mode[]).map((m) => (
            <label key={m} className={mode === m ? "mode on" : "mode"}>
              <input
                type="radio"
                name="mode"
                checked={mode === m}
                onChange={() => {
                  setMode(m);
                  setDir(m === "install" ? check.check.default_ace_dir : (check.check.found[0] ?? ""));
                }}
              />
              <strong>{m === "install" ? t.setup.modeInstall : t.setup.modeExisting}</strong>
              <span className="muted small-text">{m === "install" ? t.setup.modeInstallHint(need) : t.setup.modeExistingHint}</span>
            </label>
          ))}
        </div>

        <label>
          {mode === "install" ? t.setup.installDir : t.setup.existingDir}
          <span className="pick">
            <input value={dir} onChange={(e) => setDir(e.target.value)} />
            <button onClick={() => browse(setDir, dir)}>{t.setup.browse}</button>
          </span>
        </label>
        {mode === "existing" && check.check.found.length > 0 && (
          <p className="small-text">
            {t.setup.found}
            {check.check.found.map((f) => (
              <button key={f} className="chip" onClick={() => setDir(f)}>
                {f}
              </button>
            ))}
          </p>
        )}
        {folder && <FolderFacts folder={folder} mode={mode} need={need} />}

        <label>
          {t.setup.workspaceDir}
          <span className="pick">
            <input value={ws} onChange={(e) => setWs(e.target.value)} />
            <button onClick={() => browse(setWs, ws)}>{t.setup.browse}</button>
          </span>
        </label>
        <label>
          {t.setup.source}
          <select value={source} onChange={(e) => setSource(e.target.value)}>
            {Object.entries(t.setup.sources).map(([k, v]) => (
              <option key={k} value={k}>
                {v}
              </option>
            ))}
          </select>
        </label>

        {error && <p className="error">{error}</p>}
        <div className="row">
          <button className="primary" disabled={blocked} onClick={start}>
            {t.setup.start}
          </button>
          <button className="quiet" onClick={onSkip}>
            {t.setup.skip}
          </button>
        </div>
        <p className="muted small-text">{t.setup.skipHint}</p>
      </section>
    </main>
  );
}

function FolderFacts({ folder, mode, need }: { folder: FolderInfo; mode: Mode; need: number }) {
  const lines: { text: string; bad?: boolean }[] = [];
  if (mode === "existing") {
    if (!folder.is_ace) lines.push({ text: t.setup.notAce, bad: true });
    else {
      lines.push({ text: t.setup.isAce });
      lines.push({ text: folder.has_python ? t.setup.hasPython : t.setup.noPython });
      lines.push({ text: folder.missing_models.length ? t.setup.modelsMissing(folder.missing_models.join("、")) : t.setup.modelsOk });
    }
  } else if (folder.is_ace) {
    lines.push({ text: t.setup.isAce });
  } else if (folder.has_files) {
    lines.push({ text: t.setup.notAceInstall, bad: true });
  }
  if (folder.disk_free_gb != null) lines.push({ text: t.setup.diskFree(folder.disk_free_gb, need), bad: folder.disk_free_gb < need && !folder.is_ace });
  if (!lines.length) return null;
  return (
    <ul className="facts small-text">
      {lines.map((l) => (
        <li key={l.text} className={l.bad ? "error" : undefined}>
          {l.text}
        </li>
      ))}
    </ul>
  );
}

function Progress({ view, onRetry, onBack, onDone, onSkip }: { view: SetupView; onRetry: () => void; onBack: () => void; onDone: () => void; onSkip: () => void }) {
  const v = view.verify;
  return (
    <main className="shell setup">
      <h1>{view.ok ? t.setup.doneTitle : t.setup.title}</h1>
      <p className="muted small-text">{view.ace_dir}</p>
      <ol className="setup-steps card">
        {view.steps.map((s) => (
          <li key={s.id} className={`step ${s.state}`}>
            <span className="mark" aria-hidden="true">
              {MARK[s.state]}
            </span>
            <div>
              <div>
                {t.setup.steps[s.id]} <span className="muted small-text">· {t.setup.state[s.state]}</span>
              </div>
              {s.bytes != null && s.state === "running" && (
                <>
                  {s.total ? (
                    <div className="bar">
                      <div style={{ width: `${Math.min(100, (s.bytes / s.total) * 100)}%` }} />
                    </div>
                  ) : null}
                  <div className="muted small-text">{t.setup.bytes(gb(s.bytes), s.total ? gb(s.total) : null)}</div>
                </>
              )}
              {s.detail && (s.state === "running" || s.state === "failed") && <code className="detail">{s.detail}</code>}
            </div>
          </li>
        ))}
      </ol>

      {v && (v.cuda ? <p>{t.setup.verified(v.torch, v.device ?? "", v.vram_gb)}</p> : <p className="error">{t.setup.torchSaw(v.torch)}</p>)}
      {view.error && <p className="error">{errorText(view.error)}</p>}

      <div className="row">
        {view.running ? (
          <button onClick={() => invoke("setup_cancel")}>{t.setup.cancel}</button>
        ) : view.ok ? (
          <button className="primary" onClick={onDone}>
            {t.setup.begin}
          </button>
        ) : (
          <>
            <button className="primary" onClick={onRetry}>
              {t.setup.retry}
            </button>
            <button onClick={onBack}>{t.setup.back}</button>
            <button className="quiet" onClick={onSkip}>
              {t.setup.skip}
            </button>
          </>
        )}
      </div>

      <details>
        <summary>{t.setup.log}</summary>
        <pre className="setup-log">{view.log.join("\n")}</pre>
      </details>
    </main>
  );
}
