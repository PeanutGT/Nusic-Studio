import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { t } from "./i18n";
import Create from "./Create";
import Library from "./Library";
import Mixer from "./Mixer";
import QueueDock from "./QueueDock";
import Settings from "./Settings";
import { UpdateBanner, autoCheckEnabled, findUpdate, type Update } from "./Update";
import Setup, { type SetupCheck, type SetupView } from "./Setup";
import { errorText, type Overview, type QueueView, type Take } from "./types";
import { defaultMode, storedMode, useMode } from "./mode";
import "./App.css";

type AppInfo = { version: string; target: string };
type EngineStatus = {
  state: "stopped" | "starting" | "idle" | "busy" | "crashed";
  pid: number | null;
  models_loaded: boolean;
  model: string | null;
  job: { id: string; detail: string; effective: { device?: string } | null } | null;
};
type GpuInfo = { name: string; total_gb: number; used_gb: number };
type View = "create" | "library" | "mix" | "settings";
const VIEWS: View[] = ["create", "library", "mix", "settings"];
const SKIP_KEY = "nusic.setupSkipped";

export default function App() {
  const [view, setView] = useState<View>("create");
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [backendDown, setBackendDown] = useState(false);
  const [status, setStatus] = useState<EngineStatus | null>(null);
  const [gpu, setGpu] = useState<GpuInfo | null | undefined>(undefined);
  const [overview, setOverview] = useState<Overview | null>(null);
  const [queue, setQueue] = useState<QueueView>({ jobs: [], current: null });
  const [takes, setTakes] = useState<Take[]>([]);
  const [focusTake, setFocusTake] = useState<{ id: string } | null>(null);
  const [focusMix, setFocusMix] = useState<{ id: string } | null>(null);
  const [actionError, setActionError] = useState("");
  // First-run wizard: shown while the engine is not set up, unless the person chose to skip it.
  const [setup, setSetup] = useState<"checking" | "show" | "hide">("checking");
  const [update, setUpdate] = useState<Update | null>(null);
  const [updateDismissed, setUpdateDismissed] = useState(false);
  const { setMode } = useMode();

  const loadOverview = useCallback(() => {
    invoke<Overview>("studio_overview").then(
      (o) => {
        setOverview(o);
        setActionError("");
      },
      (e) => setActionError(errorText(e)),
    );
  }, []);
  const loadTakes = useCallback(() => {
    invoke<Take[]>("list_takes").then(setTakes, () => {});
  }, []);

  useEffect(() => {
    Promise.all([invoke<SetupCheck>("setup_check"), invoke<SetupView>("setup_status")]).then(
      ([c, v]) => {
        const skipped = localStorage.getItem(SKIP_KEY) === "1";
        // H1: pick the mode once; existing installs keep the full (pro) screen.
        if (!storedMode()) setMode(defaultMode(c.engine_ready, skipped));
        setSetup(v.running || (!c.engine_ready && !skipped) ? "show" : "hide");
      },
      () => {
        if (!storedMode()) setMode("pro");
        setSetup("hide");
      },
    );
    // Offline or no release yet: stay quiet, the Settings page can check by hand.
    if (autoCheckEnabled()) findUpdate().then(setUpdate, () => {});
  }, [setMode]);

  useEffect(() => {
    invoke<AppInfo>("get_app_info").then(setInfo, () => setBackendDown(true));
    invoke<EngineStatus>("engine_status").then(setStatus, () => {});
    invoke<QueueView>("queue_status").then(setQueue, () => {});
    loadOverview();
    loadTakes();
    const unlisten = listen<EngineStatus>("engine-status", (e) => setStatus(e.payload));
    const unlistenQueue = listen<QueueView>("queue-status", (e) => setQueue(e.payload));
    const pollGpu = () => invoke<GpuInfo | null>("gpu_info").then(setGpu, () => setGpu(null));
    pollGpu();
    const timer = window.setInterval(pollGpu, 2000);
    return () => {
      unlisten.then((f) => f());
      unlistenQueue.then((f) => f());
      window.clearInterval(timer);
    };
  }, [loadOverview, loadTakes]);

  // A finished job means a new take in the library.
  const doneCount = queue.jobs.filter((j) => j.status === "done").length;
  useEffect(loadTakes, [doneCount, loadTakes]);

  const trashTake = async (id: string) => {
    if (!window.confirm(t.trashConfirm)) return;
    await invoke("trash_take", { id }).catch((e) => setActionError(errorText(e)));
    loadTakes();
  };

  const openTake = (id: string) => {
    setFocusTake({ id });
    setView("library");
  };
  const openMix = (id: string) => {
    setFocusMix({ id });
    setView("mix");
  };

  const settingsChanged = () => {
    loadOverview();
    loadTakes();
  };

  const stateLabel = status
    ? status.state === "idle" && !status.models_loaded
      ? t.engineState.idleEmpty
      : t.engineState[status.state]
    : t.loading;
  const led = !status ? "" : status.state === "busy" || status.state === "starting" ? "busy" : status.state === "crashed" ? "err" : status.state === "idle" ? "on" : "";
  const running = queue.jobs.filter((j) => j.status === "running" || j.status === "queued").length;

  if (setup === "checking") return null;
  if (setup === "show") {
    return (
      <Setup
        onDone={() => {
          localStorage.removeItem(SKIP_KEY);
          setSetup("hide");
          settingsChanged();
        }}
        onSkip={() => {
          localStorage.setItem(SKIP_KEY, "1");
          setSetup("hide");
        }}
      />
    );
  }

  return (
    <>
      <header className="topbar">
        <div className="brand">
          <strong>{t.appName}</strong>
          <span className="muted small-text">
            {info ? `${t.version} ${info.version}` : backendDown ? t.backendUnavailable : t.loading}
          </span>
        </div>
        <nav role="tablist" aria-label={t.navLabel}>
          {VIEWS.map((v) => (
            <button
              key={v}
              role="tab"
              aria-selected={view === v}
              className={view === v ? "tab on" : "tab"}
              onClick={() => {
                setFocusTake(null);
                setFocusMix(null);
                setView(v);
              }}
            >
              {t.nav[v]}
              {v === "library" && takes.length > 0 && <span className="count">{takes.length}</span>}
            </button>
          ))}
        </nav>
        <div className="engine-readout" title={status?.model ?? undefined}>
          <span className={`led ${led}`} aria-hidden="true" />
          <span className="small-text">{stateLabel}</span>
          {gpu ? (
            <span className="vram small-text" title={`${gpu.name} · ${t.vramUsed(gpu.used_gb, gpu.total_gb)}`}>
              {t.vramShort(gpu.used_gb, gpu.total_gb)}
              <span className="bar mini">
                <span style={{ width: `${Math.min(100, (gpu.used_gb / gpu.total_gb) * 100)}%` }} />
              </span>
            </span>
          ) : (
            <span className="muted small-text">{gpu === null ? t.vramNone : ""}</span>
          )}
        </div>
      </header>

      <main className={`shell view-${view}`}>
        {overview && overview.problems.length > 0 && (
          <section className="banner" role="alert">
            <strong>{t.configProblems}</strong>
            <ul>
              {overview.problems.map((p) => (
                <li key={p}>{p}</li>
              ))}
            </ul>
          </section>
        )}
        {update && !updateDismissed && (
          <UpdateBanner update={update} current={info?.version ?? ""} running={running} onDismiss={() => setUpdateDismissed(true)} />
        )}
        {actionError && <p className="error">{actionError}</p>}

        {view === "settings" ? (
          <Settings
            overview={overview}
            onChanged={settingsChanged}
            onOpenSetup={() => setSetup("show")}
            version={info?.version ?? ""}
            onUpdateFound={(u) => {
              setUpdate(u);
              setUpdateDismissed(false);
            }}
          />
        ) : !overview ? (
          <p className="muted">{t.loading}</p>
        ) : view === "create" ? (
          <Create overview={overview} queue={queue} takes={takes} onTakesChanged={loadTakes} onOpenMix={openMix} onOpenTake={openTake} />
        ) : view === "mix" ? (
          <Mixer takes={takes} presets={overview.loudness_presets} tones={overview.tone_presets ?? []} focus={focusMix} onTakesChanged={loadTakes} />
        ) : (
          <Library
            takes={takes}
            presets={overview.loudness_presets}
            tones={overview.tone_presets ?? []}
            focus={focusTake}
            onTrash={trashTake}
            onChanged={loadTakes}
          />
        )}

        <footer className="muted small-text">
          {t.platform} {info ? info.target : "—"}
          {running > 0 ? ` · ${t.jobsActive(running)}` : ""}
        </footer>
      </main>

      <QueueDock
        queue={queue}
        detail={status?.job?.detail ?? ""}
        device={status?.job?.effective?.device}
        onOpenTake={openTake}
      />
    </>
  );
}
