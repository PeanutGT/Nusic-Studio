import { invoke } from "@tauri-apps/api/core";
import { useEffect, useRef, useState } from "react";
import { t } from "./i18n";
import { errorText, type QueueJob, type QueueView } from "./types";

const PHASES = ["loading_models", "encoding", "diffusing", "decoding", "writing"] as const;
type StepState = "done" | "current" | "todo";

function stepState(job: QueueJob, key: string): StepState {
  if (job.status === "done") return "done";
  const cur = PHASES.indexOf(job.phase as (typeof PHASES)[number]);
  const me = PHASES.indexOf(key as (typeof PHASES)[number]);
  if (cur < 0) return "todo";
  return me < cur ? "done" : me === cur ? "current" : "todo";
}

const clock = (s: number) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;

/** Bottom dock: the running job's phases and progress, the waiting jobs, the last finished ones. */
export default function QueueDock({
  queue,
  detail,
  device,
  onOpenTake,
}: {
  queue: QueueView;
  detail: string;
  device: string | undefined;
  onOpenTake: (takeId: string) => void;
}) {
  const run = queue.jobs.find((j) => j.status === "running");
  const waiting = queue.jobs.filter((j) => j.status === "queued");
  const recent = queue.jobs.filter((j) => ["done", "failed", "cancelled"].includes(j.status)).slice(-4).reverse();
  const [shown, setShown] = useState<string | null>(null);
  const started = useRef<Record<string, number>>({});
  const [, tick] = useState(0);

  // Elapsed time of the running job, counted from when this window first saw it run.
  useEffect(() => {
    if (!run) return;
    started.current[run.id] ??= Date.now();
    const timer = window.setInterval(() => tick((n) => n + 1), 1000);
    return () => window.clearInterval(timer);
  }, [run?.id]);

  const cancel = (id: string) => invoke("cancel_job", { id }).catch(() => {});
  const problem = recent.find((j) => j.id === shown && j.status !== "done");
  const elapsed = run ? (Date.now() - (started.current[run.id] ?? Date.now())) / 1000 : 0;

  return (
    <aside className="dock" aria-label={t.queueTitle}>
      <div className="dock-in">
        <div className="now" aria-live="polite">
          {run ? (
            <>
              <div className="now-top">
                <strong>{run.title}</strong>
                <span className="mono muted">{clock(elapsed)}</span>
                <span className="muted small-text">
                  {run.cancelling ? t.cancelling : [detail, device && `${t.device} ${device}`].filter(Boolean).join(" · ")}
                </span>
              </div>
              <ol className="steps">
                {PHASES.map((k) => {
                  const st = stepState(run, k);
                  return (
                    <li key={k} data-state={st}>
                      <span className={`led ${st === "done" ? "on" : st === "current" ? "busy" : ""}`} aria-hidden="true" />
                      {t.phaseShort[k]}
                      <span className="sr-only">{t.stepState[st]}</span>
                    </li>
                  );
                })}
              </ol>
              <div
                className="bar progress"
                role="progressbar"
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={Math.round(run.pct * 100)}
                aria-label={t.progress}
              >
                <div style={{ width: `${Math.round(run.pct * 100)}%` }} />
              </div>
              {run.warnings.length > 0 && <p className="dock-warn small-text">{run.warnings.join(" ")}</p>}
            </>
          ) : (
            <span className="muted">{waiting.length ? t.waitingStart : t.dockIdle}</span>
          )}
        </div>
        <div className="side">
          {run && (
            <button className="danger" disabled={run.cancelling} onClick={() => cancel(run.id)}>
              {run.cancelling ? t.cancelling : t.cancelThis}
            </button>
          )}
          {waiting.map((q) => (
            <span className="chipq" key={q.id}>
              {t.waitingChip(q.queue_position ?? 0, q.title)}
              <button aria-label={t.cancelWaiting(q.title)} onClick={() => cancel(q.id)}>
                ✕
              </button>
            </span>
          ))}
          {recent.map((j) => (
            <button
              key={j.id}
              className="chipq"
              onClick={() => (j.status === "done" && j.take_id ? onOpenTake(j.take_id) : setShown(shown === j.id ? null : j.id))}
            >
              <span className={`led ${j.status === "done" ? "on" : j.status === "failed" ? "err" : ""}`} aria-hidden="true" />
              {j.title}
              {j.status !== "done" ? `（${t.jobStatus[j.status]}）` : ""}
            </button>
          ))}
        </div>
      </div>
      {problem && (
        <div className="dock-problem" role="alert">
          <strong>{problem.title}</strong>：{problem.error ? errorText(problem.error) : t.jobStatus[problem.status]}
          {problem.error?.hint && <pre>{`${t.hint}: ${problem.error.hint}`}</pre>}
          {problem.warnings.map((w) => (
            <div key={w} className="muted small-text">
              {w}
            </div>
          ))}
          <button className="quiet" onClick={() => setShown(null)}>
            {t.close}
          </button>
        </div>
      )}
    </aside>
  );
}
