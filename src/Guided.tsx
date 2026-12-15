import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { t } from "./i18n";
import {
  PURPOSES,
  PURPOSE_ORDER,
  STEPS,
  VARIANTS,
  back,
  buildMix,
  canSkip,
  choosePurpose,
  defaultVariant,
  describe,
  done,
  findStems,
  goTo,
  initial,
  loadState,
  loudnessCheck,
  next,
  reachable,
  saveState,
  setExported,
  setJob,
  setMasterStyle,
  setMix,
  setStems,
  setTake,
  setVariant,
  skip,
  sourceTakes,
  withMaster,
  type Exported,
  type GuidedState,
  type MasterStyle,
} from "./guidedFlow";
import { errorText, type EditView, type Mix, type MixView, type Overview, type PlanInput, type QueueView, type StemsStatus, type Take } from "./types";

type Update = (f: (s: GuidedState) => GuidedState) => void;

type Props = {
  overview: Overview;
  queue: QueueView;
  takes: Take[];
  onTakesChanged: () => void;
  onOpenMix: (id: string) => void;
  onOpenTake: (id: string) => void;
  onClose: () => void;
};

/**
 * H3 guided flow: purpose → description → generation → pick a version (A/B) → stems → named
 * multitrack mix → one-click master → export. Every step calls an existing command; the step
 * logic is in guidedFlow.ts. Shown the same way in both interface modes, without the Settings page.
 */
export default function Guided({ overview, queue, takes, onTakesChanged, onOpenMix, onOpenTake, onClose }: Props) {
  const [s, setS] = useState<GuidedState>(loadState);
  const update: Update = useCallback((f) => setS((cur) => f(cur)), []);
  useEffect(() => saveState(s), [s]);

  // The generation finished (even while another step or page was open): take its take.
  const job = s.jobId ? queue.jobs.find((j) => j.id === s.jobId) : undefined;
  const jobTake = job?.status === "done" ? job.take_id : null;
  useEffect(() => {
    if (!jobTake) return;
    onTakesChanged();
    update((cur) => {
      const n = setTake(cur, jobTake);
      return cur.step === "generate" ? next(n) : n;
    });
  }, [jobTake]); // eslint-disable-line react-hooks/exhaustive-deps

  const purpose = s.purpose ? PURPOSES[s.purpose] : null;
  const preset = purpose ? overview.loudness_presets.find((p) => p.id === purpose.loudness) : undefined;
  const target = preset?.lufs ?? purpose?.lufs ?? null;
  const take = takes.find((k) => k.id === s.takeId);

  const restart = () => {
    if (!window.confirm(t.guided.restartConfirm)) return;
    update(() => initial());
  };

  const body = (() => {
    switch (s.step) {
      case "purpose":
        return <PurposeStep s={s} update={update} overview={overview} />;
      case "describe":
        return <DescribeStep s={s} update={update} overview={overview} />;
      case "generate":
        return <GenerateStep s={s} update={update} overview={overview} queue={queue} takes={takes} />;
      case "pick":
        if (take) return <PickStep s={s} update={update} take={take} />;
        return takes.length ? <p className="error">{t.guided.takeGone}</p> : <p className="muted small-text">{t.loading}</p>;
      case "stems":
        return <StemsStep s={s} update={update} takes={takes} onTakesChanged={onTakesChanged} />;
      case "mix":
        return <MixStep s={s} update={update} takes={takes} />;
      case "master":
        return <MasterStep s={s} update={update} target={target} ceiling={preset?.true_peak_db ?? null} />;
      case "export":
        return (
          <ExportStep
            s={s}
            update={update}
            target={target}
            onOpenMix={() => s.mixId && onOpenMix(s.mixId)}
            onOpenTake={() => s.takeId && onOpenTake(s.takeId)}
            onRestart={restart}
          />
        );
    }
  })();

  return (
    <section className="card guided" aria-labelledby="guided-title">
      <div className="row guided-head">
        <h2 id="guided-title">{t.guided.title}</h2>
        <span className="grow-space" />
        <button className="quiet" onClick={restart}>
          {t.guided.restart}
        </button>
        <button className="quiet" onClick={onClose}>
          {t.guided.close}
        </button>
      </div>
      <ol className="guided-steps">
        {STEPS.map((st, i) => (
          <li key={st}>
            <button
              className={st === s.step ? "step on" : reachable(s, st) && STEPS.indexOf(s.step) > i ? "step done" : "step"}
              aria-current={st === s.step ? "step" : undefined}
              disabled={!reachable(s, st)}
              onClick={() => update((cur) => goTo(cur, st))}
            >
              <span className="n">{i + 1}</span> {t.guided.steps[st]}
            </button>
          </li>
        ))}
      </ol>
      {purpose && s.purpose && (
        <p className="muted small-text">
          {t.guided.purposes[s.purpose]} · {preset ? t.guided.presetLine(preset.label ?? preset.id, preset.lufs, preset.true_peak_db) : t.guided.presetLine(purpose.loudness, purpose.lufs, null)} ·{" "}
          {t.guided.formatsLine(purpose.formats.join("、"))}
        </p>
      )}
      <p className="muted small-text hint-line explain">{t.guided.explain[s.step]}</p>

      <div className="guided-body">{body}</div>

      <div className="row actions guided-nav">
        <button onClick={() => update(back)} disabled={s.step === "purpose"}>
          {t.guided.back}
        </button>
        <span className="grow-space" />
        {canSkip(s.step) && (s.step === "master" || !done(s)) && (
          <button
            onClick={() => update((cur) => skip(cur, defaultVariant(take)))}
            disabled={s.step === "pick" && !take}
          >
            {s.step === "stems" ? t.guided.stemsSkip : s.step === "master" ? t.guided.masterSkip : t.guided.skip}
          </button>
        )}
        {s.step !== "export" && (
          <button className="primary" onClick={() => update(next)} disabled={!done(s)}>
            {t.guided.next}
          </button>
        )}
      </div>
      <p className="muted small-text">{t.guided.note}</p>
    </section>
  );
}

type StepProps = { s: GuidedState; update: Update };

function PurposeStep({ s, update, overview }: StepProps & { overview: Overview }) {
  return (
    <div className="modes purposes" role="radiogroup" aria-label={t.guided.steps.purpose}>
      {PURPOSE_ORDER.map((p) => {
        const def = PURPOSES[p];
        const lufs = overview.loudness_presets.find((x) => x.id === def.loudness)?.lufs ?? def.lufs;
        return (
          <label key={p} className={s.purpose === p ? "mode on" : "mode"}>
            <input
              type="radio"
              name="guided-purpose"
              checked={s.purpose === p}
              onChange={() => update((cur) => next(choosePurpose(cur, p)))}
            />
            <strong>{t.guided.purposes[p]}</strong>
            <span className="muted small-text">{t.guided.purposeHints[p]}</span>
            <span className="muted small-text mono">{lufs} LUFS</span>
          </label>
        );
      })}
    </div>
  );
}

function DescribeStep({ s, update, overview }: StepProps & { overview: Overview }) {
  const suggested = s.purpose ? PURPOSES[s.purpose].styles : [];
  const byId = new Map(overview.styles.map((x) => [x.id, x]));
  const others = overview.styles.filter((x) => !suggested.includes(x.id));
  const style = byId.get(s.style);
  const name = (id: string) => {
    const x = byId.get(id);
    return x ? (x.name_zh ?? x.name) : id;
  };
  return (
    <>
      <label>
        {t.description}
        <textarea
          rows={3}
          value={s.description}
          placeholder={t.descriptionPlaceholder}
          onChange={(e) => update((cur) => describe(cur, { description: e.target.value }))}
        />
      </label>
      <div className="row">
        <label className="grow">
          {t.style}
          <select value={s.style} onChange={(e) => update((cur) => describe(cur, { style: e.target.value }))}>
            <optgroup label={t.guided.purposes[s.purpose ?? ""] ?? ""}>
              {suggested
                .filter((id) => byId.has(id))
                .map((id) => (
                  <option key={id} value={id}>
                    {name(id)}
                  </option>
                ))}
            </optgroup>
            <optgroup label={t.style}>
              {others.map((x) => (
                <option key={x.id} value={x.id}>
                  {x.name_zh ?? x.name}
                </option>
              ))}
            </optgroup>
          </select>
        </label>
        <label className="small">
          {t.duration}
          <input
            type="number"
            min={style?.duration?.min ?? 10}
            max={style?.duration?.max ?? 600}
            step={5}
            value={s.duration ?? ""}
            placeholder={t.guided.lengthPlaceholder(style?.duration?.default)}
            onChange={(e) => {
              const v = e.target.value.trim() === "" ? null : Number(e.target.value);
              update((cur) => describe(cur, { duration: v != null && Number.isFinite(v) && v > 0 ? v : null }));
            }}
          />
        </label>
      </div>
      {style?.description_zh && <p className="muted small-text hint-line">{style.description_zh}</p>}
      {s.purpose === "video" && <p className="muted small-text hint-line">{t.guided.lengthVideo}</p>}
    </>
  );
}

function GenerateStep({ s, update, overview, queue, takes }: StepProps & { overview: Overview; queue: QueueView; takes: Take[] }) {
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);
  const [pick, setPick] = useState("");
  const job = s.jobId ? queue.jobs.find((j) => j.id === s.jobId) : undefined;
  const sources = sourceTakes(takes);
  const take = takes.find((k) => k.id === s.takeId);
  const style = overview.styles.find((x) => x.id === s.style);

  const start = async () => {
    if (!s.purpose) return;
    setErr("");
    setBusy(true);
    const input: PlanInput = {
      style: s.style,
      description: s.description,
      moods: [],
      workflow: PURPOSES[s.purpose].workflow,
      variants: VARIANTS,
      duration: s.duration ?? undefined,
    };
    try {
      const id = await invoke<string>("enqueue", { input });
      update((cur) => setJob(cur, id));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const active = job && (job.status === "queued" || job.status === "running");
  const pct = Math.round((job?.pct ?? 0) * 100);
  return (
    <>
      <dl className="readouts guided-summary">
        <div>
          <dt>{t.style}</dt>
          <dd>{style ? (style.name_zh ?? style.name) : s.style}</dd>
        </div>
        <div>
          <dt>{t.guided.descLabel}</dt>
          <dd>{s.description.trim() || "—"}</dd>
        </div>
        <div>
          <dt>{t.duration}</dt>
          <dd>{s.duration ? t.durationSec(s.duration) : t.guided.lengthPlaceholder(style?.duration?.default)}</dd>
        </div>
      </dl>
      {take && !s.jobId && <p className="small-text">{t.guided.jobDone(take.title)}</p>}
      {job?.status === "queued" && <p className="small-text">{t.guided.queued(job.queue_position)}</p>}
      {job?.status === "running" && (
        <>
          <p className="small-text mono" aria-live="polite">
            {t.guided.running(t.phaseShort[job.phase as keyof typeof t.phaseShort] ?? job.phase, pct)}
          </p>
          <progress max={100} value={pct} />
        </>
      )}
      {(job?.status === "failed" || job?.status === "cancelled") && (
        <p className="error small-text">
          {t.guided.jobFailed}
          {job.error ? errorText(job.error) : t.errors.cancelled}
        </p>
      )}
      {s.jobId && !job && <p className="error small-text">{t.guided.jobMissing}</p>}
      {err && <p className="error small-text">{err}</p>}
      <div className="row">
        <button className="primary" onClick={start} disabled={busy || !!active || !s.style}>
          {take || job ? t.guided.regenerate : t.guided.start}
        </button>
      </div>
      {sources.length > 0 && (
        <div className="row">
          <label className="grow">
            {t.guided.useExisting}
            <select value={pick} onChange={(e) => setPick(e.target.value)}>
              <option value="">{t.guided.useExistingNone}</option>
              {sources.map((k) => (
                <option key={k.id} value={k.id}>
                  {k.title} · {k.created.slice(0, 16).replace("T", " ")}
                </option>
              ))}
            </select>
          </label>
          <button disabled={!pick} onClick={() => update((cur) => next(setTake(cur, pick)))}>
            {t.guided.useExistingGo}
          </button>
        </div>
      )}
    </>
  );
}

/** A/B listening: one player, switching versions keeps the position and whether it plays. */
function PickStep({ s, update, take }: StepProps & { take: Take }) {
  const variants = take.checks.map((c) => c.index);
  const [listen, setListen] = useState<number>(s.variant ?? variants[0] ?? 1);
  const [views, setViews] = useState<Record<number, EditView>>({});
  const [err, setErr] = useState("");
  const audio = useRef<HTMLAudioElement>(null);
  const carry = useRef<{ at: number; play: boolean } | null>(null);

  useEffect(() => {
    if (views[listen]) return;
    let live = true;
    invoke<EditView>("edit_open", { id: take.id, variant: listen }).then(
      (v) => live && setViews((cur) => ({ ...cur, [listen]: v })),
      (e) => live && setErr(errorText(e)),
    );
    return () => {
      live = false;
    };
  }, [listen, take.id]); // eslint-disable-line react-hooks/exhaustive-deps

  const switchTo = (v: number) => {
    const a = audio.current;
    if (a) carry.current = { at: a.currentTime, play: !a.paused };
    setListen(v);
  };
  const choose = (v: number) => {
    update((cur) => setVariant(cur, v));
    invoke("annotate_take", { id: take.id, fields: { picked: v } }).catch(() => {});
  };
  const view = views[listen];
  const src = view ? convertFileSrc(view.preview) : undefined;

  return (
    <>
      <div className="ab" role="group" aria-label={t.guided.steps.pick}>
        {take.checks.map((c) => {
          const v = views[c.index];
          return (
            <div key={c.index} className={listen === c.index ? "ab-side on" : "ab-side"}>
              <button aria-pressed={listen === c.index} onClick={() => switchTo(c.index)}>
                ▶ {t.guided.variantLabel(c.index)}
              </button>
              <span className="muted small-text">{t.guided.variantFacts(v ? v.duration : null, c.qc ? c.qc.length : null)}</span>
              <button className={s.variant === c.index ? "primary" : ""} onClick={() => choose(c.index)}>
                {s.variant === c.index ? `✓ ${t.guided.picked}` : t.guided.pickThis}
              </button>
            </div>
          );
        })}
      </div>
      {src ? (
        <audio
          ref={audio}
          controls
          src={src}
          onLoadedMetadata={(e) => {
            const c = carry.current;
            carry.current = null;
            if (!c) return;
            e.currentTarget.currentTime = Math.min(c.at, e.currentTarget.duration || c.at);
            if (c.play) e.currentTarget.play().catch(() => {});
          }}
        />
      ) : (
        <p className="muted small-text">{t.guided.loadingPreview}</p>
      )}
      {err && <p className="error small-text">{err}</p>}
    </>
  );
}

function StemsStep({ s, update, takes, onTakesChanged }: StepProps & { takes: Take[]; onTakesChanged: () => void }) {
  const [st, setSt] = useState<StemsStatus | null>(null);
  const [err, setErr] = useState("");
  const started = useRef(false);
  const existing = s.takeId && s.variant != null ? findStems(takes, s.takeId, s.variant) : undefined;

  const poll = useCallback(() => {
    invoke<StemsStatus>("stems_status").then(setSt, (e) => setErr(errorText(e)));
  }, []);
  useEffect(poll, [poll]);
  const active = st?.state === "running" || st?.state === "installing";
  useEffect(() => {
    if (!active) return;
    const timer = window.setInterval(poll, 700);
    return () => window.clearInterval(timer);
  }, [active, poll]);

  // The separation this step started finished: the new take holds the stems.
  const doneId = st?.state === "done" && st.source === s.takeId ? st.take_id : null;
  useEffect(() => {
    if (!doneId) return;
    onTakesChanged();
    if (started.current) {
      started.current = false;
      update((cur) => setStems(cur, doneId));
    }
  }, [doneId]); // eslint-disable-line react-hooks/exhaustive-deps

  const call = async (cmd: string, args?: Record<string, unknown>) => {
    setErr("");
    try {
      await invoke(cmd, args);
    } catch (e) {
      setErr(errorText(e));
    }
    poll();
  };
  const start = async () => {
    if (!s.takeId || s.variant == null) return;
    setErr("");
    try {
      // the version as it plays: with its saved edit list
      const v = await invoke<EditView>("edit_open", { id: s.takeId, variant: s.variant });
      started.current = true;
      await call("stems_start", { input: { id: s.takeId, variant: s.variant, ops: v.ops, model: "htdemucs", device: "auto" } });
    } catch (e) {
      setErr(errorText(e));
    }
  };

  const mine = st?.source === s.takeId;
  const pct = Math.round((st?.pct ?? 0) * 100);
  const chosen = s.stemsTake ? takes.find((k) => k.id === s.stemsTake) : undefined;
  return (
    <>
      {chosen && <p className="small-text">✓ {chosen.title}</p>}
      {s.stemsSkipped && <p className="small-text">✓ {t.guided.stemsSkip}</p>}
      {existing && existing.id !== s.stemsTake && (
        <p className="small-text">
          {t.guided.stemsFound(existing.title)}{" "}
          <button onClick={() => update((cur) => next(setStems(cur, existing.id)))}>{t.guided.stemsUse}</button>
        </p>
      )}
      {!st ? (
        <p className="muted small-text">{t.loading}</p>
      ) : !st.installed && st.state !== "installing" ? (
        <>
          <p className="small-text">{t.stems.notInstalled}</p>
          <button onClick={() => call("stems_install")}>{t.stems.install}</button>
        </>
      ) : active ? (
        <>
          <p className="small-text mono" aria-live="polite">
            {mine || st.state === "installing" ? `${t.stems.phase[st.phase] ?? st.phase} ${st.state === "running" ? `${pct}%` : ""}` : t.stems.busyOther}
          </p>
          {st.state === "running" && <progress max={100} value={pct} />}
          <button onClick={() => call("stems_cancel")}>{t.stems.cancel}</button>
        </>
      ) : (
        <button className={s.stemsTake ? "" : "primary"} onClick={start}>
          {t.guided.stemsStart}
        </button>
      )}
      {st?.state === "failed" && mine && (
        <p className="error small-text">
          {t.stems.failed}
          {st.error}
        </p>
      )}
      {err && <p className="error small-text">{err}</p>}
      <p className="muted small-text">{t.stems.hint}</p>
    </>
  );
}

/** The flow's mix, read fresh from disk (it may have been edited in the mixer meanwhile). */
function useMix(id: string | null, onGone: () => void) {
  const [mix, setMixState] = useState<Mix | null>(null);
  const [err, setErr] = useState("");
  useEffect(() => {
    setMixState(null);
    setErr("");
    if (!id) return;
    let live = true;
    invoke<Mix>("mix_get", { id }).then(
      (m) => live && setMixState(m),
      () => {
        if (!live) return;
        setErr(t.guided.mixGone);
        onGone();
      },
    );
    return () => {
      live = false;
    };
  }, [id]); // eslint-disable-line react-hooks/exhaustive-deps
  return { mix, setMix: setMixState, err };
}

/** Render (and save) the mix and play the result, with its measured loudness. */
function Listen({ mix, target }: { mix: Mix; target: number | null }) {
  const [view, setView] = useState<MixView | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const render = async () => {
    setBusy(true);
    setErr("");
    try {
      setView(await invoke<MixView>("mix_render", { mix }));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  // a changed mix makes the old preview stale
  const key = JSON.stringify(mix);
  useEffect(() => setView(null), [key]);
  const check = target != null ? loudnessCheck(view?.lufs ?? null, target) : null;
  return (
    <div className="guided-listen">
      <button onClick={render} disabled={busy}>
        {busy ? t.guided.rendering : t.guided.listen}
      </button>
      {view && (
        <>
          <audio controls src={convertFileSrc(view.preview)} />
          <p className="small-text mono">{t.guided.measured(view.lufs, view.true_peak_db)}</p>
          {check && mix.master && <p className={check.ok ? "small-text" : "small-text error"}>{check.ok ? t.guided.onTarget(check.diff) : t.guided.offTarget(check.diff)}</p>}
        </>
      )}
      {err && <p className="error small-text">{err}</p>}
    </div>
  );
}

function MixStep({ s, update, takes }: StepProps & { takes: Take[] }) {
  const [makeErr, setMakeErr] = useState("");
  const making = useRef(false);
  const { mix, setMix: setLocal, err } = useMix(s.mixId, () => {});
  const take = takes.find((k) => k.id === s.takeId);
  const stems = s.stemsTake ? takes.find((k) => k.id === s.stemsTake) : undefined;

  // Make the mix on arrival: one named track per stem (or the whole version on one track).
  useEffect(() => {
    if (s.mixId || making.current || !take || (s.stemsTake && !stems)) return;
    const m = buildMix(t.guided.mixName(take.title, t.guided.purposes[s.purpose ?? ""] ?? ""), s, stems, t.stems.names, t.guided.wholeTrack);
    if (!m) return;
    making.current = true;
    invoke<Mix>("mix_save", { mix: m })
      .then((saved) => update((cur) => setMix(cur, saved.id)), (e) => setMakeErr(errorText(e)))
      .finally(() => (making.current = false));
  }, [s.mixId, take, stems]); // eslint-disable-line react-hooks/exhaustive-deps

  // save track changes shortly after the last one
  const dirty = useRef(false);
  useEffect(() => {
    if (!mix || !dirty.current) return;
    const timer = window.setTimeout(() => {
      dirty.current = false;
      invoke("mix_save", { mix }).catch((e) => setMakeErr(errorText(e)));
    }, 400);
    return () => window.clearTimeout(timer);
  }, [mix]);
  const edit = (i: number, patch: Partial<Mix["tracks"][number]>) => {
    if (!mix) return;
    dirty.current = true;
    setLocal({ ...mix, tracks: mix.tracks.map((tr, j) => (j === i ? { ...tr, ...patch } : tr)) });
  };

  if (err)
    return (
      <>
        <p className="error small-text">{err}</p>
        <button onClick={() => update((cur) => setMix(cur, null))}>{t.guided.mixRemake}</button>
      </>
    );
  if (!mix) return <p className="muted small-text">{makeErr || t.guided.mixMaking}</p>;
  return (
    <>
      <p className="small-text">
        <strong>{mix.name}</strong>
      </p>
      <table className="guided-tracks">
        <tbody>
          {mix.tracks.map((tr, i) => (
            <tr key={i}>
              <th scope="row">{tr.name}</th>
              <td>
                <label className="inline">
                  <span className="sr-only">{t.guided.trackGain}</span>
                  <input
                    type="range"
                    min={-24}
                    max={6}
                    step={0.5}
                    value={tr.gain_db}
                    aria-label={`${tr.name} ${t.guided.trackGain}`}
                    onChange={(e) => edit(i, { gain_db: Number(e.target.value) })}
                  />
                </label>
              </td>
              <td className="mono small-text">
                {tr.gain_db > 0 ? "+" : ""}
                {tr.gain_db.toFixed(1)} dB
              </td>
              <td>
                <label className="inline">
                  <input type="checkbox" checked={tr.mute} onChange={(e) => edit(i, { mute: e.target.checked })} /> {t.guided.trackMute}
                </label>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      <Listen mix={mix} target={null} />
      {makeErr && <p className="error small-text">{makeErr}</p>}
    </>
  );
}

function MasterStep({ s, update, target, ceiling }: StepProps & { target: number | null; ceiling: number | null }) {
  const { mix } = useMix(s.mixId, () => update((cur) => back(setMix(cur, null))));
  const mastered = useMemo(() => (mix ? withMaster(mix, s) : null), [mix, s]);
  const styles: MasterStyle[] = ["punch", "natural"];
  return (
    <>
      <div className="modes" role="radiogroup" aria-label={t.master.title}>
        {styles.map((m) => (
          <label key={m} className={!s.masterSkipped && s.masterStyle === m ? "mode on" : "mode"}>
            <input type="radio" name="guided-master" checked={!s.masterSkipped && s.masterStyle === m} onChange={() => update((cur) => setMasterStyle(cur, m))} />
            <strong>{t.master.styleName[m]}</strong>
            <span className="muted small-text">{t.guided.masterStyles[m]}</span>
          </label>
        ))}
      </div>
      {s.masterSkipped && <p className="small-text">{t.guided.masterSkipped}</p>}
      {target != null && !s.masterSkipped && (
        <p className="small-text mono">
          {t.master.colTarget} {target} LUFS{ceiling != null ? ` · ${t.master.ceiling(ceiling)} dBTP` : ""}
        </p>
      )}
      {mastered ? <Listen mix={mastered} target={target} /> : <p className="muted small-text">{t.loading}</p>}
    </>
  );
}

function ExportStep({
  s,
  update,
  target,
  onOpenMix,
  onOpenTake,
  onRestart,
}: StepProps & { target: number | null; onOpenMix: () => void; onOpenTake: () => void; onRestart: () => void }) {
  const { mix } = useMix(s.mixId, () => update((cur) => goTo(setMix(cur, null), "mix")));
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  useEffect(() => {
    if (mix && !name) setName(mix.name);
  }, [mix]); // eslint-disable-line react-hooks/exhaustive-deps
  const formats = s.purpose ? PURPOSES[s.purpose].formats : [];

  const go = async () => {
    if (!mix) return;
    setBusy(true);
    setErr("");
    try {
      const rec = await invoke<Exported>("mix_export", { mix: withMaster(mix, s), input: { name, formats, stems: false } });
      update((cur) => setExported(cur, { dir: rec.dir, files: rec.files, lufs: rec.lufs, true_peak_db: rec.true_peak_db }));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const x = s.exported;
  const check = x && target != null && !s.masterSkipped ? loudnessCheck(x.lufs, target) : null;
  return (
    <>
      <div className="row">
        <label className="grow">
          {t.guided.exportName}
          <input value={name} onChange={(e) => setName(e.target.value)} />
        </label>
        <button className="primary" onClick={go} disabled={!mix || busy || !formats.length}>
          {busy ? t.guided.exporting : t.guided.exportGo}
        </button>
      </div>
      {s.masterSkipped && <p className="small-text">{t.guided.masterSkipped}</p>}
      {x && (
        <div className="guided-result" aria-live="polite">
          <p className="small-text">{t.guided.exported(x.files.join("、"))}</p>
          <p className="small-text mono">{t.guided.measured(x.lufs, x.true_peak_db)}</p>
          {check && <p className={check.ok ? "small-text" : "small-text error"}>{check.ok ? t.guided.onTarget(check.diff) : t.guided.offTarget(check.diff)}</p>}
          <p className="small-text">
            {t.guided.folder}：<code>{x.dir}</code>
          </p>
        </div>
      )}
      {err && <p className="error small-text">{err}</p>}
      <div className="row">
        <button onClick={onOpenMix} disabled={!s.mixId}>
          {t.guided.openMix}
        </button>
        <button onClick={onOpenTake} disabled={!s.takeId}>
          {t.guided.openTake}
        </button>
        <button className="quiet" onClick={onRestart}>
          {t.guided.restart}
        </button>
      </div>
    </>
  );
}

