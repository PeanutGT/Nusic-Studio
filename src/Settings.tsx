import { invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useState } from "react";
import { t } from "./i18n";
import { ModePicker, Pro, useMode } from "./mode";
import { UpdateSection, type Update } from "./Update";
import { KnobInput, fmtVal, layerLabel, layerRank, parseKnob, rangeOf } from "./knobs";
import { errorText, type ConfigView, type Knob, type KnobTable, type KnobValue, type Overview, type Style } from "./types";

type AppSettings = { ace_step_dir: string; workspace_dir: string };

const dig = (o: unknown, key: string): unknown =>
  key.split(".").reduce<unknown>((x, k) => (x && typeof x === "object" ? (x as Record<string, unknown>)[k] : undefined), o);

/** Engine folder, workspace, restart and log (app settings, not the workspace config). */
function EngineSection({ onSaved, onOpenSetup }: { onSaved: () => void; onOpenSetup: () => void }) {
  const [s, setS] = useState<AppSettings>({ ace_step_dir: "", workspace_dir: "" });
  const [note, setNote] = useState("");
  const [log, setLog] = useState<string[] | null>(null);
  useEffect(() => {
    invoke<AppSettings>("get_settings").then(setS, () => {});
  }, []);
  const save = async () => {
    try {
      await invoke("save_settings", { settings: s });
      setNote(t.saved);
      onSaved();
    } catch (e) {
      setNote(errorText(e));
    }
  };
  const restart = () => invoke("restart_engine").then(() => setNote(t.restarted), (e) => setNote(errorText(e)));
  const loadLog = () => invoke<string[]>("engine_log").then(setLog, () => setLog([]));
  return (
    <section className="card">
      <h2>{t.settingsTitle}</h2>
      <label>
        {t.aceDir}
        <input value={s.ace_step_dir} placeholder={t.aceDirPlaceholder} onChange={(e) => setS({ ...s, ace_step_dir: e.target.value })} />
      </label>
      <label>
        {t.workspaceDir}
        <input value={s.workspace_dir} onChange={(e) => setS({ ...s, workspace_dir: e.target.value })} />
      </label>
      <div className="row">
        <button className="primary" onClick={save}>
          {t.save}
        </button>
        <button onClick={restart}>{t.restartEngine}</button>
        <button onClick={onOpenSetup}>{t.setup.reopen}</button>
        {note && <span className="muted small-text">{note}</span>}
      </div>
      <details onToggle={(e) => (e.currentTarget.open ? loadLog() : undefined)}>
        <summary>{t.showLog}</summary>
        <button onClick={loadLog}>{t.refreshLog}</button>
        <pre className="log">{log && log.length ? log.join("\n") : t.logEmpty}</pre>
      </details>
    </section>
  );
}

type Field = { key: string; label: string; options?: string[]; number?: boolean };

/** The everyday workspace settings, with "changed by you" markers and per-key reset. */
function CommonSection({ overview, onSaved }: { overview: Overview; onSaved: () => void }) {
  const [view, setView] = useState<ConfigView | null>(null);
  const [draft, setDraft] = useState<Record<string, string>>({});
  const [note, setNote] = useState("");
  const { pro } = useMode();
  const load = useCallback(() => {
    invoke<ConfigView>("get_config").then((v) => {
      setView(v);
      setDraft({});
    }, (e) => setNote(errorText(e)));
  }, []);
  useEffect(load, [load]);
  if (!view) return <section className="card">{note || t.loading}</section>;
  const tiers = Object.keys((dig(view.config, "hardware.tiers") as object) ?? {});
  const fields: Field[] = [
    { key: "hardware.tier", label: t.cfg.tier, options: ["auto", ...tiers] },
    { key: "quality.default", label: t.cfg.quality, options: Object.keys(overview.presets) },
    { key: "workflow.default", label: t.cfg.workflow, options: overview.workflows.map((w) => w.id) },
    { key: "generation.duration", label: t.cfg.duration, number: true },
    { key: "postprocess.loudness_lufs", label: t.cfg.lufs, number: true },
    { key: "postprocess.true_peak_db", label: t.cfg.truePeak, number: true },
    { key: "postprocess.loop_crossfade", label: t.cfg.crossfade, number: true },
  ];
  const cur = (f: Field) => draft[f.key] ?? String(dig(view.config, f.key) ?? "");
  const changed = fields.filter((f) => draft[f.key] != null && draft[f.key] !== String(dig(view.config, f.key) ?? ""));
  const save = async () => {
    let problems: string[] = [];
    try {
      for (const f of changed) {
        const raw = draft[f.key].trim();
        if (raw === "") continue;
        problems = await invoke<string[]>("set_setting", { key: f.key, value: f.number ? Number(raw) : raw });
      }
      setNote(problems.length ? t.savedWithProblems(problems[0]) : t.saved);
      load();
      onSaved();
    } catch (e) {
      setNote(errorText(e));
    }
  };
  const reset = async (key: string) => {
    await invoke("unset_setting", { key }).catch((e) => setNote(errorText(e)));
    load();
    onSaved();
  };
  const label = (key: string) => fields.find((f) => f.key === key)?.label;
  return (
    <section className="card">
      <h2>{t.commonTitle}</h2>
      <div className="grid2">
        {fields.map((f) => (
          <label key={f.key}>
            <span>
              {f.label} <span className="muted small-text">{view.user_keys.includes(f.key) ? t.changedByYou : t.builtinMark}</span>
            </span>
            {f.options ? (
              <select value={cur(f)} onChange={(e) => setDraft({ ...draft, [f.key]: e.target.value })}>
                {f.options.map((o) => (
                  <option key={o} value={o}>
                    {f.key === "quality.default" ? (t.qualityNames[o] ?? o) : f.key === "workflow.default" ? (overview.workflows.find((w) => w.id === o)?.name_zh ?? o) : o}
                  </option>
                ))}
              </select>
            ) : (
              <input type="number" step="any" value={cur(f)} onChange={(e) => setDraft({ ...draft, [f.key]: e.target.value })} />
            )}
          </label>
        ))}
      </div>
      <div className="row">
        <button className="primary" disabled={!changed.length} onClick={save}>
          {t.saveSettings}
        </button>
        {note && <span className="muted small-text">{note}</span>}
      </div>
      {view.user_keys.length > 0 && pro && (
        <details>
          <summary>{t.userKeys(view.user_keys.length)}</summary>
          <table className="plain">
            <tbody>
              {view.user_keys.map((k) => (
                <tr key={k}>
                  <td>
                    {label(k) && <span>{label(k)} </span>}
                    <code className="small-text">{k}</code>
                  </td>
                  <td className="mono">{fmtVal(dig(view.config, k) as KnobValue)}</td>
                  <td className="right">
                    <button className="quiet" onClick={() => reset(k)}>
                      {t.reset}
                    </button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </details>
      )}
    </section>
  );
}

/** One knob row of the parameter table: value, source layer, range; edit into a chosen layer or reset. */
function KnobRow({ k, table, onChange }: { k: Knob; table: KnobTable; onChange: (msg: string) => void }) {
  const targets: [string, string][] =
    k.layer === "tier"
      ? [[`hardware.tiers.${table.tier}`, t.layer.tier(table.tier)]]
      : [
          ["generation", t.layer.generation],
          [`quality.presets.${table.quality}`, t.onlyPreset(t.qualityNames[table.quality] ?? table.quality)],
          ["engine_overrides", t.layer.overridesAll],
        ];
  const initial = targets.find(([p]) => k.path?.startsWith(`${p}.`))?.[0] ?? targets[0][0];
  const [target, setTarget] = useState(initial);
  const [raw, setRaw] = useState(k.value == null ? "" : String(k.value));
  const shadowed = layerRank(k.source) > layerRank(target);
  const save = async () => {
    const v = parseKnob(k, raw);
    if (v === "") return onChange(t.fillValue);
    try {
      const problems = await invoke<string[]>("set_setting", { key: `${target}.${k.key}`, value: v });
      onChange(problems.length ? t.savedWithProblems(problems[0]) : t.knobSaved(k.label, fmtVal(v)));
    } catch (e) {
      onChange(errorText(e));
    }
  };
  const reset = async () => {
    for (const p of k.user_paths) await invoke("unset_setting", { key: p }).catch(() => {});
    onChange(t.knobReset(k.label));
  };
  return (
    <tr>
      <td>
        <strong>{k.label}</strong>
        <div>
          <code className="small-text">{k.key}</code>
        </div>
        <div className="muted small-text">{k.help}</div>
      </td>
      <td className="nowrap">
        <strong className="mono">{fmtVal(k.value)}</strong>
        <div className="muted small-text">
          {layerLabel(k.source)}
          {k.from_user ? t.changedByYou : ""}
        </div>
        {k.adjusted_from != null && <div className="muted small-text">{t.adjusted(fmtVal(k.adjusted_from))}</div>}
        <div className="muted small-text">{t.range(rangeOf(k))}</div>
      </td>
      <td>
        <div className="knob-edit">
          <KnobInput
            knob={k}
            id={`kt-${k.key}`}
            value={raw}
            empty={k.type === "bool" || k.type === "choice" ? t.pickOne : undefined}
            onChange={setRaw}
          />
          <select aria-label={t.saveTo} value={target} onChange={(e) => setTarget(e.target.value)}>
            {targets.map(([p, l]) => (
              <option key={p} value={p}>
                {l}
              </option>
            ))}
          </select>
        </div>
        {shadowed && <p className="muted small-text">{t.shadowed(layerLabel(k.source))}</p>}
        <div className="row">
          <button onClick={save}>{t.save}</button>
          {k.user_paths.length > 0 && (
            <button className="quiet" title={k.user_paths.join("\n")} onClick={reset}>
              {t.resetBuiltin}
            </button>
          )}
        </div>
      </td>
    </tr>
  );
}

/** Every tunable generation setting (defaults/knobs.json) for one quality preset, plus the layer tables. */
function KnobSection() {
  const [quality, setQuality] = useState<string | null>(null);
  const [table, setTable] = useState<KnobTable | null>(null);
  const [note, setNote] = useState("");
  const [rev, setRev] = useState(0);
  useEffect(() => {
    invoke<KnobTable>("knob_table", { quality }).then(setTable, (e) => setNote(errorText(e)));
  }, [quality, rev]);
  if (!table) return <section className="card">{note || t.loading}</section>;
  const groups = [...new Set(table.knobs.map((k) => k.group))];
  const pkeys = [...new Set(Object.values(table.presets).flatMap(Object.keys))].filter((k) => !k.startsWith("_"));
  const tkeys = [...new Set(Object.values(table.tiers).flatMap(Object.keys))].filter((k) => !k.startsWith("_"));
  const ov = Object.entries(table.engine_overrides).filter(([k]) => !k.startsWith("_"));
  const changed = (msg: string) => {
    setNote(msg);
    setRev((n) => n + 1);
  };
  return (
    <section className="card">
      <h2>{t.knobsTitle}</h2>
      <p className="muted small-text">{t.knobsIntro}</p>
      <div className="row">
        <label className="small">
          {t.viewPreset}
          <select value={table.quality} onChange={(e) => setQuality(e.target.value)}>
            {Object.keys(table.presets).map((q) => (
              <option key={q} value={q}>
                {t.qualityNames[q] ?? q}
              </option>
            ))}
          </select>
        </label>
        <p className="small muted">
          {t.tier} <strong>{table.tier}</strong>
        </p>
      </div>
      {note && <p className="note small-text">{note}</p>}
      {table.warnings.length > 0 && (
        <ul className="warnings">
          {table.warnings.map((w) => (
            <li key={w}>{w}</li>
          ))}
        </ul>
      )}
      {groups.map((g) => (
        <div key={g} className="table-wrap">
          <h3>{table.groups[g] ?? g}</h3>
          <table className="knobs">
            <thead>
              <tr>
                <th>{t.colParam}</th>
                <th>{t.colValue}</th>
                <th>{t.colEdit}</th>
              </tr>
            </thead>
            <tbody>
              {table.knobs
                .filter((k) => k.group === g)
                .map((k) => (
                  <KnobRow key={`${k.key}-${table.quality}-${rev}`} k={k} table={table} onChange={changed} />
                ))}
            </tbody>
          </table>
        </div>
      ))}

      <h3>{t.presetTable}</h3>
      <div className="table-wrap">
        <table className="plain">
          <thead>
            <tr>
              <th>{t.quality}</th>
              {pkeys.map((k) => (
                <th key={k}>{k}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {Object.entries(table.presets).map(([q, p]) => (
              <tr key={q} className={q === table.quality ? "current" : undefined}>
                <td>
                  <strong>{q}</strong>
                  {q === table.quality ? t.currentMark : ""}
                </td>
                {pkeys.map((k) => (
                  <td key={k} className="mono">
                    {fmtVal(p[k])}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <h3>{t.tierTable}</h3>
      <div className="table-wrap">
        <table className="plain">
          <thead>
            <tr>
              <th>{t.tier}</th>
              {tkeys.map((k) => (
                <th key={k}>{k}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {Object.entries(table.tiers).map(([n, c]) => (
              <tr key={n} className={n === table.tier ? "current" : undefined}>
                <td>
                  <strong>{n}</strong>
                  {n === table.tier ? t.yourCard : ""}
                </td>
                {tkeys.map((k) => (
                  <td key={k} className="mono">
                    {fmtVal(c[k])}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <p className="muted small-text">
        {ov.length ? t.overridesLine(ov.map(([k, v]) => `${k} = ${fmtVal(v)}`).join("、")) : t.overridesEmpty}
      </p>
      {table.not_passed.length > 0 && (
        <details>
          <summary>{t.notPassed(table.not_passed.length)}</summary>
          <ul>
            {table.not_passed.map((x) => (
              <li key={x.key}>
                <code>{x.key}</code>：{x.label}
              </li>
            ))}
          </ul>
        </details>
      )}
    </section>
  );
}

type StyleDraft = { id: string; name: string; description: string; caption: string; avoid: string; bmin: string; bmax: string; dur: string; keys: string };

function draftOf(s: Style): StyleDraft {
  const bpm = s.bpm == null ? [] : Array.isArray(s.bpm) ? s.bpm : [s.bpm];
  return {
    id: s.id,
    name: s.name_zh ?? s.name ?? "",
    description: s.description_zh ?? s.description ?? "",
    caption: s.caption ?? "",
    avoid: s.avoid ?? "",
    bmin: bpm.length ? String(bpm[0]) : "",
    bmax: bpm.length ? String(bpm[bpm.length - 1]) : "",
    dur: s.duration?.default != null ? String(s.duration.default) : "",
    keys: (s.keys ?? []).join(", "),
  };
}

/** The style library: built-in and the person's own styles; edit saves into the workspace. */
function StyleSection({ overview, onSaved }: { overview: Overview; onSaved: () => void }) {
  const [editing, setEditing] = useState<{ base: Style; d: StyleDraft } | null>(null);
  const [note, setNote] = useState("");
  const isUser = (s: Style) => (s._source ?? "").includes("user");
  const save = async () => {
    if (!editing) return;
    const { base, d } = editing;
    const obj: Record<string, unknown> = { ...base };
    delete obj._source;
    Object.assign(obj, {
      id: d.id,
      name: base.name || d.name,
      name_zh: d.name,
      description: base.description || d.description,
      description_zh: d.description,
      caption: d.caption,
      avoid: d.avoid,
      keys: d.keys.split(",").map((x) => x.trim()).filter(Boolean),
    });
    if (d.bmin !== "" && d.bmax !== "") obj.bpm = [Number(d.bmin), Number(d.bmax)];
    if (d.dur !== "") obj.duration = { ...(base.duration ?? {}), default: Number(d.dur) };
    try {
      await invoke("save_style", { style: obj });
      setEditing(null);
      setNote(t.styleSaved);
      onSaved();
    } catch (e) {
      setNote(errorText(e));
    }
  };
  const remove = async (s: Style) => {
    if (!window.confirm(t.styleDeleteConfirm(s.name_zh ?? s.name))) return;
    await invoke("delete_style", { id: s.id }).catch((e) => setNote(errorText(e)));
    onSaved();
  };
  const field = (k: keyof StyleDraft, label: string, type = "text") =>
    editing && (
      <label>
        {label}
        <input type={type} value={editing.d[k]} onChange={(e) => setEditing({ ...editing, d: { ...editing.d, [k]: e.target.value } })} />
      </label>
    );
  return (
    <section className="card">
      <h2>{t.stylesTitle}</h2>
      {note && <p className="note small-text">{note}</p>}
      <table className="plain">
        <tbody>
          {overview.styles.map((s) => (
            <tr key={s.id}>
              <td>
                <strong>{s.name_zh ?? s.name}</strong>{" "}
                <span className="muted small-text">{isUser(s) ? (s._source === "user" ? t.styleYours : t.styleEdited) : t.styleBuiltin}</span>
              </td>
              <td className="right nowrap">
                <button onClick={() => setEditing({ base: s, d: draftOf(s) })}>{t.edit}</button>{" "}
                {isUser(s) && (
                  <button className="quiet" onClick={() => remove(s)}>
                    {s._source === "user" ? t.delete : t.resetBuiltin}
                  </button>
                )}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      {editing && (
        <div className="style-editor">
          <h3>{t.styleEditTitle(editing.base.name_zh ?? editing.base.name)}</h3>
          <p className="muted small-text">{t.styleEditHint}</p>
          {field("id", t.styleId)}
          {field("name", t.styleName)}
          {field("description", t.styleDesc)}
          <label>
            {t.styleCaption}
            <textarea rows={3} value={editing.d.caption} onChange={(e) => setEditing({ ...editing, d: { ...editing.d, caption: e.target.value } })} />
          </label>
          {field("avoid", t.styleAvoid)}
          <div className="grid3">
            {field("bmin", t.bpmMin, "number")}
            {field("bmax", t.bpmMax, "number")}
            {field("dur", t.styleDuration, "number")}
          </div>
          {field("keys", t.styleKeys)}
          <div className="row">
            <button className="primary" onClick={save}>
              {t.saveStyle}
            </button>
            <button className="quiet" onClick={() => setEditing(null)}>
              {t.cancel}
            </button>
          </div>
        </div>
      )}
    </section>
  );
}

/** Engine folders first (they work even when the workspace config cannot be read), then the workspace settings. */
export default function Settings({
  overview,
  onChanged,
  onOpenSetup,
  version,
  onUpdateFound,
}: {
  overview: Overview | null;
  onChanged: () => void;
  onOpenSetup: () => void;
  version: string;
  onUpdateFound: (u: Update) => void;
}) {
  return (
    <div className="settings">
      <section className="card">
        <h2>{t.uiMode.title}</h2>
        <ModePicker />
        <p className="muted small-text">{t.uiMode.note}</p>
      </section>
      <EngineSection onSaved={onChanged} onOpenSetup={onOpenSetup} />
      <UpdateSection current={version} onFound={onUpdateFound} />
      {overview && (
        <>
          <CommonSection overview={overview} onSaved={onChanged} />
          <Pro>
            <StyleSection overview={overview} onSaved={onChanged} />
            <KnobSection />
          </Pro>
        </>
      )}
    </div>
  );
}
