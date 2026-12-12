import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { t } from "./i18n";
import { Explain, Pro, useMode } from "./mode";
import { KnobInput, fmtVal, layerLabel, parseKnob, rangeOf } from "./knobs";
import Guided from "./Guided";
import { STEPS, loadOpen, loadState, saveOpen } from "./guidedFlow";
import {
  errorText,
  type CaptionPart,
  type KnobTable,
  type KnobValue,
  type Overview,
  type Plan,
  type PlanInput,
  type QueueView,
  type Style,
  type Take,
} from "./types";

type Mark = "use" | "avoid";
type Instr = Record<string, Mark>;

const num = (s: string) => (s.trim() === "" || !Number.isFinite(Number(s)) ? undefined : Number(s));
const PARTS: CaptionPart[] = ["override", "description", "extra", "instruments", "moods", "style"];

function styleInstr(s: Style | undefined): Instr {
  const m: Instr = {};
  s?.instruments?.suggest?.forEach((i) => (m[i] = "use"));
  s?.instruments?.avoid?.forEach((i) => (m[i] = "avoid"));
  return m;
}

/** What goes to ACE-Step, live: caption tags by origin (the person's own outlined), numbers, per-take changes. */
function SendOut({ plan, onEditCaption }: { plan: Plan; onEditCaption: (() => void) | null }) {
  const { spec, params: p } = plan;
  const kept = new Set(spec.caption.split(", ").map((x) => x.toLowerCase()));
  const yours = new Set<CaptionPart>(["override", "description", "extra"]);
  if (spec.instruments?.mode === "custom") yours.add("instruments");
  const lm = p.thinking && p.lm_model ? String(p.lm_model).replace("acestep-5Hz-lm-", "") : t.lmOff;
  const readouts: [string, unknown][] = [
    ["BPM", spec.bpm],
    [t.keyLabel, spec.key],
    [t.lengthLabel, t.durationSec(Number(p.duration ?? spec.duration))],
    [t.variantsLabel, p.batch_size],
    [t.modelLabel, String(p.dit_model ?? "").replace("acestep-v15-", "")],
    [t.stepsLabel, p.inference_steps],
    ["CFG", p.guidance_scale],
    ["shift", p.shift],
    [t.lmLabel, lm],
    [t.quantLabel, p.quantization ? "int8" : t.none],
  ];
  const own = Object.entries(spec.engine_params ?? {});
  const warnings = [...spec.warnings, ...plan.warnings];
  const { pro } = useMode();
  return (
    <div className="sendout" aria-live="polite">
      <h3>{t.sendoutTitle}</h3>
      {PARTS.map((k) => {
        const tags = (spec.caption_parts[k] ?? []).filter((x) => kept.has(x.toLowerCase()));
        if (!tags.length) return null;
        return (
          <div className="tagrow" key={k}>
            <span className="src">{t.captionPart[k]}</span>
            {tags.map((x) => (
              <span key={x} className={yours.has(k) ? "tag yours" : "tag"}>
                {x}
              </span>
            ))}
          </div>
        );
      })}
      <Pro>
      <dl className="readouts">
        {readouts
          .filter(([, v]) => v != null && v !== "")
          .map(([label, v]) => (
            <div key={label}>
              <dt>{label}</dt>
              <dd>{String(v)}</dd>
            </div>
          ))}
      </dl>
      <p className="muted small-text">{t.tierLine(plan.tier, t.qualityNames[plan.quality] ?? plan.quality)}</p>
      {own.length > 0 && (
        <p className="muted small-text">{t.ownParams(own.map(([k, v]) => `${k} = ${fmtVal(v)}`).join("、"))}</p>
      )}
      </Pro>
      {warnings.length > 0 && (
        <ul className="warnings">
          {warnings.map((w) => (
            <li key={w}>{w}</li>
          ))}
        </ul>
      )}
      {onEditCaption && pro && (
        <button className="quiet" onClick={onEditCaption}>
          {t.editCaption}
        </button>
      )}
    </div>
  );
}

type CreateProps = {
  overview: Overview;
  queue: QueueView;
  takes: Take[];
  onTakesChanged: () => void;
  onOpenMix: (id: string) => void;
  onOpenTake: (id: string) => void;
};

/** The create page: the guided flow (H3) when it is open, else the form below. */
export default function Create(props: CreateProps) {
  const [guided, setGuided] = useState(loadOpen);
  const toggle = (open: boolean) => {
    saveOpen(open);
    setGuided(open);
  };
  if (guided) return <Guided {...props} onClose={() => toggle(false)} />;
  // where an earlier flow stopped, if it got past choosing a purpose
  const saved = loadState();
  const resumeAt = saved.purpose ? saved.step : null;
  return (
    <>
      <section className="card guided-entry">
        <button className="primary big" onClick={() => toggle(true)}>
          {resumeAt ? t.guided.resume(t.guided.steps[resumeAt]) : t.guided.open}
        </button>
        <p className="muted small-text">
          {t.guided.openHint} {STEPS.map((st) => t.guided.steps[st]).join(" → ")}
        </p>
      </section>
      <CreateForm overview={props.overview} />
    </>
  );
}

/** The create form: description, style, moods, instruments, use, length; advanced fields and
 *  per-take generation settings; a live preview of what will be sent; queue. */
function CreateForm({ overview }: { overview: Overview }) {
  const styles = useMemo(
    () => [...overview.styles].sort((a, b) => Number(b.id === "from-description") - Number(a.id === "from-description")),
    [overview.styles],
  );
  const [style, setStyle] = useState(styles[0]?.id ?? "");
  const [description, setDescription] = useState("");
  const [moods, setMoods] = useState<string[]>([]);
  const [instr, setInstr] = useState<Instr | null>(null);
  const [workflow, setWorkflow] = useState(overview.default_workflow);
  const [duration, setDuration] = useState("");
  const [quality, setQuality] = useState("");
  const [bpm, setBpm] = useState("");
  const [keySig, setKeySig] = useState("");
  const [variants, setVariants] = useState("");
  const [seed, setSeed] = useState("");
  const [title, setTitle] = useState("");
  const [extra, setExtra] = useState("");
  const [caption, setCaption] = useState<string | null>(null);
  const [engine, setEngine] = useState<Record<string, KnobValue>>({});
  const [knobs, setKnobs] = useState<KnobTable | null>(null);
  const [plan, setPlan] = useState<Plan | null>(null);
  const [error, setError] = useState("");
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  // H1: in beginner mode the hidden advanced fields are left out of what is sent (built-in defaults).
  const { pro } = useMode();
  const planSeq = useRef(0);
  const captionBox = useRef<HTMLTextAreaElement>(null);

  const styleObj = styles.find((s) => s.id === style);
  const marks = instr ?? styleInstr(styleObj);
  const label = (id: string) => overview.instruments.find((x) => x.id === id)?.label ?? id;

  useEffect(() => {
    invoke<KnobTable>("knob_table", { quality: null }).then(setKnobs, () => setKnobs(null));
  }, []);

  const input = (): PlanInput => ({
    style,
    description,
    moods,
    workflow,
    quality: (pro && quality) || undefined,
    duration: num(duration),
    bpm: pro ? num(bpm) : undefined,
    key: (pro && keySig.trim()) || undefined,
    variants: pro ? num(variants) : undefined,
    seed: pro ? num(seed) : undefined,
    title: (pro && title.trim()) || undefined,
    caption_extra: pro ? extra : "",
    caption_override: caption != null && caption.trim() ? caption : undefined,
    instruments: instr ? Object.keys(instr).filter((i) => instr[i] === "use") : undefined,
    avoid_instruments: instr ? Object.keys(instr).filter((i) => instr[i] === "avoid") : [],
    engine_params: pro ? engine : {},
  });

  useEffect(() => {
    const seq = ++planSeq.current;
    const timer = window.setTimeout(() => {
      invoke<Plan>("plan_track", { input: input() }).then(
        (p) => {
          if (seq !== planSeq.current) return;
          setPlan(p);
          setError("");
        },
        (e) => seq === planSeq.current && setError(errorText(e)),
      );
    }, 300);
    return () => window.clearTimeout(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [style, description, moods, instr, workflow, duration, quality, bpm, keySig, variants, seed, title, extra, caption, engine, pro]);

  const enqueue = async () => {
    setError("");
    setBusy(true);
    try {
      await invoke<string>("enqueue", { input: input() });
      setNote(t.queued);
      window.setTimeout(() => setNote(""), 2500);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const toggleMood = (id: string) => setMoods((m) => (m.includes(id) ? m.filter((x) => x !== id) : [...m, id]));
  const cycleInstr = (id: string) => {
    const next = { ...marks };
    const v = next[id];
    if (v === "use") next[id] = "avoid";
    else if (v === "avoid") delete next[id];
    else next[id] = "use";
    setInstr(next);
  };
  const use = Object.keys(marks).filter((i) => marks[i] === "use");
  const avoid = Object.keys(marks).filter((i) => marks[i] === "avoid");
  const perTake = knobs?.knobs.filter((k) => k.per_request) ?? [];
  const groups = [...new Set(perTake.map((k) => k.group))];
  const wf = overview.workflows.find((w) => w.id === workflow);
  const dur = styleObj?.duration ?? {};

  return (
    <div className="create">
      <section className="card">
        <h2>{t.createTitle}</h2>
        <Explain text={t.uiMode.explain.create} />
        <label>
          {t.description}
          <textarea
            rows={3}
            value={description}
            placeholder={t.descriptionPlaceholder}
            onChange={(e) => setDescription(e.target.value)}
          />
        </label>
        <label>
          {t.style}
          <select
            value={style}
            onChange={(e) => {
              setStyle(e.target.value);
              setInstr(null);
            }}
          >
            {styles.map((s) => (
              <option key={s.id} value={s.id}>
                {s.name_zh ?? s.name}
              </option>
            ))}
          </select>
        </label>
        {styleObj?.description_zh && <p className="muted small-text hint-line">{styleObj.description_zh}</p>}

        <div className="chips" role="group" aria-label={t.moods}>
          <span className="muted">{t.moods}</span>
          {overview.moods.map((m) => (
            <button
              key={m.id}
              className={moods.includes(m.id) ? "chip on" : "chip"}
              aria-pressed={moods.includes(m.id)}
              title={m.caption ?? undefined}
              onClick={() => toggleMood(m.id)}
            >
              {m.label_zh ?? m.id}
            </button>
          ))}
        </div>

        <details className="instr">
          <summary>
            <span>{t.instruments}</span>{" "}
            <span className="muted small-text">
              {t.instrSummary(
                instr != null,
                use.map(label).join("、"),
                avoid.map(label).join("、"),
              )}
            </span>
          </summary>
          <p className="muted small-text">{t.instrHint}</p>
          <div className="chips" role="group" aria-label={t.instruments}>
            {overview.instruments.map((x) => {
              const v = marks[x.id];
              return (
                <button
                  key={x.id}
                  className={`chip ichip ${v ?? ""}`}
                  aria-pressed={v === "use" ? true : v === "avoid" ? "mixed" : false}
                  onClick={() => cycleInstr(x.id)}
                >
                  {v === "use" ? "✓ " : v === "avoid" ? "✕ " : ""}
                  {x.label}
                </button>
              );
            })}
            {instr && (
              <button className="quiet" onClick={() => setInstr(null)}>
                {t.instrReset}
              </button>
            )}
          </div>
        </details>

        <div className="row">
          <label className="grow">
            {t.workflow}
            <select value={workflow} onChange={(e) => setWorkflow(e.target.value)}>
              {overview.workflows.map((w) => (
                <option key={w.id} value={w.id}>
                  {w.name_zh ?? w.name ?? w.id}
                </option>
              ))}
            </select>
          </label>
          <label className="small">
            {t.duration}
            <input
              type="number"
              min={5}
              max={600}
              step={5}
              value={duration}
              placeholder={dur.default ? t.styleDefault(dur.default) : t.durationAuto}
              onChange={(e) => setDuration(e.target.value)}
            />
          </label>
        </div>
        {wf?.description_zh && <p className="muted small-text hint-line">{wf.description_zh}</p>}

        <Pro>
        <details>
          <summary>{t.advancedBasic}</summary>
          <div className="grid3">
            <label>
              {t.quality}
              <select value={quality} onChange={(e) => setQuality(e.target.value)}>
                <option value="">{t.byWorkflow}</option>
                {Object.keys(overview.presets).map((q) => (
                  <option key={q} value={q}>
                    {t.qualityNames[q] ?? q}
                  </option>
                ))}
              </select>
            </label>
            <label>
              BPM
              <input type="number" min={30} max={300} value={bpm} placeholder={t.auto} onChange={(e) => setBpm(e.target.value)} />
            </label>
            <label>
              {t.keyLabel}
              <input value={keySig} placeholder={t.keyPlaceholder} onChange={(e) => setKeySig(e.target.value)} />
            </label>
            <label>
              {t.variantsLabel}
              <input
                type="number"
                min={1}
                max={8}
                value={variants}
                placeholder={t.byQuality}
                onChange={(e) => setVariants(e.target.value)}
              />
            </label>
            <label>
              {t.seed}
              <input type="number" min={-1} value={seed} placeholder={t.random} onChange={(e) => setSeed(e.target.value)} />
            </label>
            <label>
              {t.titleLabel}
              <input value={title} placeholder={t.auto} onChange={(e) => setTitle(e.target.value)} />
            </label>
          </div>
          <label>
            {t.extraTags}
            <input value={extra} placeholder={t.extraPlaceholder} onChange={(e) => setExtra(e.target.value)} />
          </label>
        </details>

        <details open={Object.keys(engine).length > 0 || undefined}>
          <summary>{t.advancedEngine}</summary>
          <p className="muted small-text">{t.engineHint}</p>
          {!knobs && <p className="muted">{t.loading}</p>}
          {groups.map((g) => (
            <fieldset key={g} className="knob-group">
              <legend>{knobs?.groups[g] ?? g}</legend>
              <div className="grid3">
                {perTake
                  .filter((k) => k.group === g)
                  .map((k) => {
                    const eff = plan?.params[k.key];
                    const src = plan?.sources[k.key];
                    return (
                      <div key={k.key} className="knob-field">
                        <label htmlFor={`kp-${k.key}`} title={k.help}>
                          {k.label} <span className="muted small-text">（{rangeOf(k)}）</span>
                        </label>
                        <KnobInput
                          knob={k}
                          id={`kp-${k.key}`}
                          value={engine[k.key]}
                          empty={k.type === "bool" || k.type === "choice" ? t.bySettingsVal(fmtVal(eff)) : fmtVal(eff)}
                          onChange={(raw) => {
                            const v = parseKnob(k, raw);
                            setEngine((cur) => {
                              const next = { ...cur };
                              if (v === "") delete next[k.key];
                              else next[k.key] = v;
                              return next;
                            });
                          }}
                        />
                        <p className="muted small-text">
                          {eff == null ? t.builtinValue : t.fromLayer(layerLabel(src))}
                        </p>
                      </div>
                    );
                  })}
              </div>
            </fieldset>
          ))}
          {Object.keys(engine).length > 0 && (
            <button className="quiet" onClick={() => setEngine({})}>
              {t.engineReset}
            </button>
          )}
        </details>
        </Pro>
      </section>

      <section className="card sendout-card">
        {plan ? (
          <SendOut
            plan={plan}
            onEditCaption={
              caption == null
                ? () => {
                    setCaption(plan.spec.caption);
                    window.setTimeout(() => captionBox.current?.focus(), 30);
                  }
                : null
            }
          />
        ) : (
          <p className="muted">{t.planning}</p>
        )}
        {caption != null && (
          <div className="caption-edit">
            <label>
              {t.captionManual}
              <textarea
                ref={captionBox}
                rows={4}
                maxLength={1000}
                value={caption}
                onChange={(e) => setCaption(e.target.value)}
              />
            </label>
            <button className="quiet" onClick={() => setCaption(null)}>
              {t.captionAuto}
            </button>
          </div>
        )}
        {error && <p className="error">{error}</p>}
        <div className="row actions">
          <button className="primary" onClick={enqueue} disabled={!plan || busy}>
            {pro ? t.enqueue : t.uiMode.buttons.enqueue}
          </button>
          <span className="muted small-text">{note || t.enqueueHint}</span>
        </div>
      </section>
    </div>
  );
}
