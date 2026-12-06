import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useId, useRef, useState } from "react";
import { t } from "./i18n";
import { errorText, type PluginInfo, type PluginList, type PluginSlot } from "./types";

const EMPTY: PluginList = { dirs: [], plugins: [], failed: [] };
const fmtName = (f: PluginInfo["format"]) => (f === "vst3" ? "VST3" : "CLAP");
const keyOf = (p: { format: string; path: string; id: string }) => `${p.format}|${p.path}|${p.id}`;

/** The last scan, and a way to scan again (progress from the plugin host's events). */
export function usePluginList() {
  const [list, setList] = useState<PluginList | null>(null);
  const [scanning, setScanning] = useState<string | null>(null);
  const [err, setErr] = useState("");
  useEffect(() => {
    invoke<PluginList>("plugin_list").then(setList, () => setList(EMPTY));
  }, []);
  const scan = async (dirs: string[]) => {
    setErr("");
    setScanning("");
    const stop = await listen<{ event: string; data: { path?: string } }>("plugin-event", (e) => {
      if (e.payload.event === "scanning") setScanning(e.payload.data.path ?? "");
    });
    try {
      setList(await invoke<PluginList>("plugin_scan", { dirs }));
    } catch (e) {
      setErr(errorText(e));
    } finally {
      stop();
      setScanning(null);
    }
  };
  return { list, scanning, err, scan };
}

/**
 * A third-party effect chain (E6f), in order. Rust renders it in the plugin-host process, so a
 * crashing plugin fails the render instead of the app.
 */
export default function PluginChain({ value, disabled, onChange }: { value: PluginSlot[]; disabled?: boolean; onChange: (chain: PluginSlot[]) => void }) {
  const { list, scanning, err, scan } = usePluginList();
  const win = usePluginWindows(value, onChange);
  const effects = (list?.plugins ?? []).filter((p) => !p.instrument);
  const [pick, setPick] = useState("");
  const [showFailed, setShowFailed] = useState(false);
  const chosen = effects.find((p) => keyOf(p) === pick) ?? effects[0];
  const dirs = list?.dirs ?? [];
  const set = (i: number, patch: Partial<PluginSlot>) => onChange(value.map((s, n) => (n === i ? { ...s, ...patch } : s)));
  const move = (i: number, d: -1 | 1) => {
    win.closeAll();
    const out = [...value];
    [out[i], out[i + d]] = [out[i + d], out[i]];
    onChange(out);
  };
  const addFolder = async () => {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const dir = await open({ directory: true }).catch(() => null);
    if (typeof dir === "string" && !dirs.includes(dir)) scan([...dirs, dir]);
  };

  return (
    <div className="plugins small-text">
      {value.length > 0 && (
        <ol className="plugin-chain">
          {value.map((s, i) => (
            <li key={`${keyOf(s)}#${i}`} className={s.bypass ? "bypassed" : ""}>
              <span className="tag">{fmtName(s.format)}</span>
              <strong>{s.name || s.id}</strong>
              {s.state && <span className="muted">{t.plug.saved}</span>}
              <span className="grow" />
              <button className={`ms${win.isOpen(i) ? " on" : ""}`} disabled={disabled} onClick={() => win.open(i)} title={t.plug.windowHint}>
                {win.isOpen(i) ? t.plug.windowOpen : t.plug.window}
              </button>
              <button className={`ms${s.bypass ? " on" : ""}`} aria-pressed={!!s.bypass} disabled={disabled} onClick={() => set(i, { bypass: !s.bypass })} title={t.plug.bypassHint}>
                {t.plug.bypass}
              </button>
              <button className="ms" disabled={disabled || i === 0} onClick={() => move(i, -1)} aria-label={t.plug.up}>
                ↑
              </button>
              <button className="ms" disabled={disabled || i === value.length - 1} onClick={() => move(i, 1)} aria-label={t.plug.down}>
                ↓
              </button>
              <button
                className="link"
                disabled={disabled}
                onClick={() => {
                  win.closeAll();
                  onChange(value.filter((_, n) => n !== i));
                }}
              >
                {t.plug.remove}
              </button>
            </li>
          ))}
        </ol>
      )}
      <div className="row plugin-add">
        {effects.length > 0 ? (
          <>
            <select aria-label={t.plug.choose} value={chosen ? keyOf(chosen) : ""} onChange={(e) => setPick(e.target.value)} disabled={disabled}>
              {effects.map((p) => (
                <option key={keyOf(p)} value={keyOf(p)}>
                  {p.name}（{fmtName(p.format)}{p.vendor ? `・${p.vendor}` : ""}）
                </option>
              ))}
            </select>
            <button
              disabled={disabled || !chosen || value.length >= 8}
              onClick={() => chosen && onChange([...value, { format: chosen.format, path: chosen.path, id: chosen.id, name: chosen.name }])}
            >
              {t.plug.add}
            </button>
          </>
        ) : (
          <span className="muted">{list && list.scanned ? t.plug.noneFound : t.plug.notScanned}</span>
        )}
        <button disabled={scanning !== null} onClick={() => scan(dirs)}>
          {scanning !== null ? t.plug.scanning : t.plug.scan}
        </button>
        <button className="link" disabled={scanning !== null} onClick={addFolder}>
          {t.plug.addFolder}
        </button>
      </div>
      {scanning ? <div className="muted mono">{scanning}</div> : null}
      {list?.scanned && scanning === null && (
        <div className="muted">
          {t.plug.found(effects.length, (list.plugins.length - effects.length), list.failed.length)}
          {list.failed.length > 0 && (
            <button className="link" onClick={() => setShowFailed(!showFailed)}>
              {showFailed ? t.plug.hideFailed : t.plug.showFailed}
            </button>
          )}
        </div>
      )}
      {showFailed && (
        <ul className="muted plugin-failed">
          {list!.failed.map((f) => (
            <li key={f.path}>
              <span className="mono">{f.path}</span>：{f.error === "crashed during an earlier scan" ? t.plug.crashed : f.error}
            </li>
          ))}
        </ul>
      )}
      {dirs.length > 0 && <div className="muted">{t.plug.folders(dirs.join("、"))}</div>}
      {(err || win.err) && <div className="error">{err || win.err}</div>}
    </div>
  );
}

type WindowEvent = { event: "state" | "closed" | "exited"; data: { key?: string; state?: string } | null };

/** How long window edits settle before they become one change (and one re-render). */
const SETTLE_MS = 700;

/**
 * The plugins' own windows (E6f-2), opened in the window host. Edits made there come back as
 * the slot's saved state, so preview and export render what the window shows. Windows close
 * when the chain's order changes and when this panel goes away.
 */
function usePluginWindows(value: PluginSlot[], onChange: (chain: PluginSlot[]) => void) {
  const base = useId();
  const [open, setOpen] = useState<Record<string, number>>({});
  const [err, setErr] = useState("");
  const latest = useRef({ value, onChange, open });
  latest.current = { value, onChange, open };
  const pending = useRef<Record<number, string>>({});
  const timer = useRef<number | undefined>(undefined);
  const serial = useRef(0);

  const apply = () => {
    window.clearTimeout(timer.current);
    timer.current = undefined;
    const p = pending.current;
    pending.current = {};
    const { value, onChange } = latest.current;
    if (!Object.keys(p).length) return;
    const next = value.map((s, i) => (p[i] !== undefined && p[i] !== s.state ? { ...s, state: p[i] } : s));
    if (next.some((s, i) => s !== value[i])) onChange(next);
  };

  useEffect(() => {
    let stop: (() => void) | undefined;
    let gone = false;
    listen<WindowEvent>("plugin-window", (e) => {
      const { event, data } = e.payload;
      if (event === "exited") {
        apply();
        setOpen({});
        return;
      }
      const i = data?.key !== undefined ? latest.current.open[data.key] : undefined;
      if (i === undefined || !data) return;
      if (data.state !== undefined) pending.current[i] = data.state;
      if (event === "closed") {
        apply();
        setOpen((o) => {
          const { [data.key!]: _, ...rest } = o;
          return rest;
        });
      } else if (timer.current === undefined) {
        timer.current = window.setTimeout(apply, SETTLE_MS);
      }
    }).then((f) => (gone ? f() : (stop = f)));
    return () => {
      gone = true;
      stop?.();
      for (const key of Object.keys(latest.current.open)) invoke("plugin_close", { key }).catch(() => {});
      window.clearTimeout(timer.current);
    };
  }, []);

  const isOpen = (i: number) => Object.values(open).includes(i);
  return {
    err,
    isOpen,
    open: async (i: number) => {
      const s = value[i];
      if (!s) return;
      const key = Object.keys(open).find((k) => open[k] === i) ?? `${base}:${i}:${++serial.current}`;
      setErr("");
      setOpen((o) => ({ ...o, [key]: i }));
      latest.current.open = { ...latest.current.open, [key]: i };
      try {
        await invoke("plugin_open", { key, slot: s, title: s.name || s.id });
      } catch (e) {
        setErr(errorText(e));
        setOpen((o) => {
          const { [key]: _, ...rest } = o;
          return rest;
        });
      }
    },
    closeAll: () => {
      for (const key of Object.keys(open)) invoke("plugin_close", { key }).catch(() => {});
      apply();
      setOpen({});
    },
  };
}
