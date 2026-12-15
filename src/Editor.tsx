import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { t } from "./i18n";
import AutomationLane, { cutPoints } from "./Automation";
import Accomp from "./Accomp";
import AddTrack from "./AddTrack";
import AiEdit from "./AiEdit";
import Issues from "./Issues";
import { Explain, Pro, useMode } from "./mode";
import MasterPanel, { useMaster } from "./Master";
import { fmtTime, opText } from "./editText";
import { fmtHz, hzAt, levelAt, SPEC_TICKS, specImage, yOf, type SpecImage } from "./Spectrogram";
import Stems from "./Stems";
import FineSep from "./FineSep";
import Transcribe from "./Transcribe";
import EffectsEditor from "./Effects";
import PluginChain from "./Plugins";
import ToneEditor from "./Tone";
import { errorText, type AutoPoint, type EditOp, type EditView, type Effects, type EqSettings, type LoudnessPreset, type MasterSel, type Musical, type PluginSlot, type Spectrogram, type Take, type TonePreset, type VersionInfo } from "./types";
import Versions from "./Versions";

const GAIN_MIN = -60;
const GAIN_MAX = 24;
const okGain = (db: number) => Number.isFinite(db) && db !== 0 && db >= GAIN_MIN && db <= GAIN_MAX;

type Sel = [number, number];

/** The edit list's EQ (E4): the editor keeps at most one and edits it in place. */
const eqOf = (ops: EditOp[]): EqSettings | null => {
  for (let i = ops.length - 1; i >= 0; i--) {
    const o = ops[i];
    if (o.op === "eq") {
      const { op: _, ...eq } = o;
      return eq;
    }
  }
  return null;
};

/** The edit list's built-in effects (E6c): at most one, edited in place like the EQ. */
const fxOf = (ops: EditOp[]): Effects | null => {
  const o = ops.find((x) => x.op === "fx");
  if (!o || o.op !== "fx") return null;
  const { op: _, ...fx } = o;
  return fx;
};

/** The edit list's volume automation (E5); the editor keeps at most one, always last. */
const volumeOf = (ops: EditOp[]): AutoPoint[] | null => {
  const o = ops.find((x) => x.op === "volume");
  return o && o.op === "volume" ? o.points : null;
};

/**
 * Add edits to the list. An EQ or effects op replaces the one of its kind already there.
 * The volume automation stays the last op, so its times are those of the waveform on screen:
 * other edits go in before it, and a cut moves its points along.
 */
export function addOps(ops: EditOp[], add: EditOp[]): EditOp[] {
  let out = [...ops];
  for (const o of add) {
    const vi = out.findIndex((x) => x.op === "volume");
    if (o.op === "volume") {
      out = out.filter((x) => x.op !== "volume");
      if (o.points.length) out.push(o);
      continue;
    }
    if (o.op !== "eq" && o.op !== "fx" && o.op !== "plugins") {
      if (vi < 0) out.push(o);
      else {
        const v = out[vi] as Extract<EditOp, { op: "volume" }>;
        const points = o.op === "delete" ? cutPoints(v.points, o.start, o.end) : v.points;
        out = [...out.slice(0, vi), o, ...out.slice(vi + 1)];
        if (points.length) out.push({ op: "volume", points });
      }
      continue;
    }
    // one EQ, one effects op and one plugin chain per list, edited in place
    const i = out.findIndex((x) => x.op === o.op);
    if (i >= 0) out = out.map((x, n) => (n === i ? o : x)).filter((x, n) => n === i || x.op !== o.op);
    else if (vi < 0) out.push(o);
    else out.splice(vi, 0, o);
  }
  return out;
}

const withEq = (ops: EditOp[], eq: EqSettings | null): EditOp[] =>
  eq ? addOps(ops, [{ op: "eq", ...eq }]) : ops.filter((o) => o.op !== "eq");
const withFx = (ops: EditOp[], fx: Effects | null): EditOp[] =>
  fx ? addOps(ops, [{ op: "fx", ...fx }]) : ops.filter((o) => o.op !== "fx");

/** The edit list's plugin chain (E6f); like the EQ, one per list, edited in place. */
const chainOf = (ops: EditOp[]): PluginSlot[] => {
  const o = ops.find((x) => x.op === "plugins");
  return o && o.op === "plugins" ? o.chain : [];
};
const withChain = (ops: EditOp[], chain: PluginSlot[]): EditOp[] =>
  chain.length ? addOps(ops, [{ op: "plugins", chain }]) : ops.filter((o) => o.op !== "plugins");

/** What the waveform and the player show: the edit preview or the master preview. */
type Shown = { duration: number; peaks: [number, number][]; preview: string };

function draw(c: HTMLCanvasElement, view: Shown, pos: number, sel: Sel | null, beats: number[], spec: SpecImage | null) {
  const dpr = window.devicePixelRatio || 1;
  const w = c.clientWidth;
  const h = c.clientHeight;
  if (!w || !h) return;
  c.width = Math.round(w * dpr);
  c.height = Math.round(h * dpr);
  const g = c.getContext("2d");
  if (!g) return;
  g.setTransform(dpr, 0, 0, dpr, 0, 0);
  g.clearRect(0, 0, w, h);
  const css = getComputedStyle(c);
  const fg = css.getPropertyValue("--fg").trim() || "#888";
  const muted = css.getPropertyValue("--muted").trim() || "#888";
  const accent = css.getPropertyValue("--accent").trim() || "#c60";
  const dur = view.duration || 1;
  const x = (s: number) => (s / dur) * w;
  const mid = h / 2;

  // spectrogram (E6a) under everything else, with frequency guides
  if (spec) {
    g.imageSmoothingEnabled = true;
    g.drawImage(spec.img, 0, 0, w, h);
    g.font = "10px system-ui, sans-serif";
    for (const hz of SPEC_TICKS) {
      if (hz >= spec.spec.f_max) continue;
      const y = Math.round(yOf(spec.spec, hz) * h);
      g.fillStyle = "#fff";
      g.globalAlpha = 0.18;
      g.fillRect(0, y, w, 1);
      g.globalAlpha = 0.75;
      g.fillText(fmtHz(hz), 4, y - 2);
    }
    g.globalAlpha = 1;
  }

  if (sel) {
    g.fillStyle = accent;
    g.globalAlpha = 0.13;
    g.fillRect(x(sel[0]), 0, x(sel[1]) - x(sel[0]), h);
    g.globalAlpha = 0.55;
    g.fillRect(x(sel[0]), 0, 1, h);
    g.fillRect(x(sel[1]) - 1, 0, 1, h);
  }

  if (!spec) {
    g.fillStyle = fg;
    g.globalAlpha = 0.12;
    g.fillRect(0, Math.floor(mid), w, 1);
  }

  // beat grid (E5): faint ticks, skipped when beats would be closer than 4 px
  if (beats.length > 1 && x(beats[1]) - x(beats[0]) >= 4) {
    g.fillStyle = spec ? "#fff" : fg;
    g.globalAlpha = spec ? 0.15 : 0.1;
    for (const b of beats) g.fillRect(Math.round(x(b)), 0, 1, h);
  }

  // One column per CSS pixel, min/max over the buckets it covers; the played part is darker.
  const peaks = view.peaks;
  const n = peaks.length;
  const amp = mid - 3;
  const ph = x(pos);
  for (let i = 0; i < w && n && !spec; i++) {
    const b0 = Math.floor((i / w) * n);
    const b1 = Math.max(b0 + 1, Math.floor(((i + 1) / w) * n));
    let lo = 0;
    let hi = 0;
    for (let b = b0; b < b1 && b < n; b++) {
      lo = Math.min(lo, peaks[b][0]);
      hi = Math.max(hi, peaks[b][1]);
    }
    const top = mid - Math.min(1, hi) * amp;
    const bot = mid - Math.max(-1, lo) * amp;
    const played = i < ph;
    g.fillStyle = played ? fg : muted;
    g.globalAlpha = played ? 0.8 : 0.5;
    g.fillRect(i, top, 1, Math.max(1, bot - top));
  }

  g.globalAlpha = 1;
  g.fillStyle = accent;
  g.fillRect(Math.round(ph) - 1, 0, 2, h);
  g.beginPath();
  g.moveTo(ph - 5, 0);
  g.lineTo(ph + 5, 0);
  g.lineTo(ph, 6);
  g.fill();
}

/** Listen to one take, compare its variants and build a non-destructive edit list. */
export default function Editor({
  take,
  presets,
  tones,
  master,
  onMaster,
  onClose,
  onState,
  onTakesChanged,
}: {
  take: Take;
  presets: LoudnessPreset[];
  /** Tone (EQ) presets (E4). */
  tones: TonePreset[];
  /** The one-click master picked for this take (E2); the export uses it too. */
  master: MasterSel | null;
  onMaster: (m: MasterSel | null) => void;
  onClose: () => void;
  /** Reports the variant and edit list in the editor, so the export can use them. */
  onState: (variant: number, ops: EditOp[]) => void;
  /** A new take was made from this one (stems, E5). */
  onTakesChanged?: () => void;
}) {
  const [variant, setVariant] = useState<number>(take.picked ?? take.checks[0]?.index ?? 1);
  const [view, setView] = useState<EditView | null>(null);
  const [hist, setHist] = useState<{ stack: EditOp[][]; at: number }>({ stack: [[]], at: 0 });
  const [sel, setSel] = useState<Sel | null>(null);
  const [pos, setPos] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [loop, setLoop] = useState(true);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [selDb, setSelDb] = useState("-6");
  const [fadeIn, setFadeIn] = useState("2");
  const [fadeOut, setFadeOut] = useState("3");
  const [allDb, setAllDb] = useState("-3");
  const [width, setWidth] = useState(0);
  const [scheme, setScheme] = useState(0);
  const [listen, setListen] = useState<"edit" | "master">("edit");
  const audio = useRef<HTMLAudioElement>(null);
  const canvas = useRef<HTMLCanvasElement>(null);
  const req = useRef(0);
  /** Where the playhead should be, kept across preview swaps (a new src resets the element to 0). */
  const at = useRef(0);
  /** Set when the player gets a new preview file: whether to keep playing once it has loaded. */
  const resume = useRef<{ play: boolean } | null>(null);
  const drag = useRef<{ s0: number; x0: number; moved: boolean } | null>(null);
  const playingNow = useRef(false);

  const ops = hist.stack[hist.at];
  const eq = eqOf(ops);
  const fx = fxOf(ops);
  const vol = volumeOf(ops);
  const [autoEdit, setAutoEdit] = useState(false);
  // H1: beginner mode hides the spectrogram, beat snapping and automation drawing; the edit list
  // (and so the render) is the same in both modes.
  const { pro } = useMode();
  const [music, setMusic] = useState<Musical | null>(null);
  const [musicBusy, setMusicBusy] = useState(false);
  const [grid, setGrid] = useState(true);
  const [snap, setSnap] = useState(false);
  const [display, setDisplay] = useState<"wave" | "spec">(() => (localStorage.getItem("editor.display") === "spec" ? "spec" : "wave"));
  const [spec, setSpec] = useState<SpecImage | null>(null);
  const [specFor, setSpecFor] = useState("");
  const [probe, setProbe] = useState<string | null>(null);
  const specReq = useRef(0);
  const musicReq = useRef(0);
  const [toneOpen, setToneOpen] = useState(false);
  // open the tone panel when an EQ shows up (a preset, a suggested fix, a saved edit list)
  useEffect(() => {
    if (eq) setToneOpen(true);
  }, [!!eq]); // eslint-disable-line react-hooks/exhaustive-deps
  const mastered = useMaster(take.id, variant, ops, master);
  const onMasterSide = listen === "master" && !!master && !!mastered.view;
  const shown: Shown | null = onMasterSide ? mastered.view : view;
  const dur = shown?.duration ?? 0;
  const src = shown ? convertFileSrc(shown.preview) : null;
  const lastSrc = useRef<string | null>(null);

  // Spectrogram (E6a) of the preview on screen, one column per device pixel (in steps of 256).
  const specCols = Math.min(2048, Math.max(256, Math.ceil((width * (window.devicePixelRatio || 1)) / 256) * 256));
  const specKey = shown ? `${shown.preview}|${specCols}` : "";
  const onSpec = pro && display === "spec";
  useEffect(() => {
    localStorage.setItem("editor.display", display);
    if (!onSpec || !shown || !width || specKey === specFor) return;
    const id = ++specReq.current;
    invoke<Spectrogram>("spectrogram", { path: shown.preview, cols: specCols })
      .then((sp) => {
        if (id !== specReq.current) return;
        setSpec(specImage(sp));
        setSpecFor(specKey);
      })
      .catch((e) => id === specReq.current && setErr(errorText(e)));
  }, [display, specKey, width]); // eslint-disable-line react-hooks/exhaustive-deps
  // A new preview resets the player to 0 and pauses it: remember whether to carry on from the same spot.
  useLayoutEffect(() => {
    if (lastSrc.current && src && lastSrc.current !== src) resume.current ??= { play: playingNow.current };
    lastSrc.current = src;
  }, [src]);

  /** ops === null opens the variant's saved edits; otherwise renders (and saves) `ops`. Stale replies are dropped. */
  const load = useCallback(
    async (v: number, next: EditOp[] | null) => {
      const id = ++req.current;
      setBusy(true);
      setErr("");
      try {
        const res =
          next === null
            ? await invoke<EditView>("edit_open", { id: take.id, variant: v })
            : await invoke<EditView>("edit_render", { id: take.id, variant: v, ops: next });
        if (id !== req.current) return;
        setView(res);
        if (next === null) setHist({ stack: [res.ops], at: 0 });
      } catch (e) {
        if (id !== req.current) return;
        setErr(errorText(e));
      } finally {
        if (id === req.current) setBusy(false);
      }
    },
    [take.id],
  );

  useEffect(() => {
    setSel(null);
    load(variant, null);
  }, [variant, load]);

  useEffect(() => onState(variant, ops), [variant, ops]); // eslint-disable-line react-hooks/exhaustive-deps

  // Tempo, beats and key of what is being edited (E5); a moment after the edits settle.
  useEffect(() => {
    const n = ++musicReq.current;
    setMusicBusy(true);
    const timer = window.setTimeout(async () => {
      try {
        const m = await invoke<Musical>("music_analyze", { id: take.id, variant, ops });
        if (n === musicReq.current) setMusic(m);
      } catch {
        if (n === musicReq.current) setMusic(null);
      } finally {
        if (n === musicReq.current) setMusicBusy(false);
      }
    }, 400);
    return () => window.clearTimeout(timer);
  }, [take.id, variant, ops]);
  const beats = !onMasterSide && music ? music.beats : [];
  /** Nearest beat when snapping is on. */
  const snapTo = (s: number) => {
    if (!snap || !pro || !beats.length) return s;
    return beats.reduce((best, b) => (Math.abs(b - s) < Math.abs(best - s) ? b : best), beats[0]);
  };

  const commit = (next: EditOp[]) => {
    setHist((h) => ({ stack: [...h.stack.slice(0, h.at + 1), next], at: h.at + 1 }));
    load(variant, next);
  };
  const undo = () => {
    if (hist.at === 0) return;
    setHist({ ...hist, at: hist.at - 1 });
    setSel(null);
    load(variant, hist.stack[hist.at - 1]);
  };
  const redo = () => {
    if (hist.at >= hist.stack.length - 1) return;
    setHist({ ...hist, at: hist.at + 1 });
    setSel(null);
    load(variant, hist.stack[hist.at + 1]);
  };

  const seek = (s: number) => {
    const v = Math.min(Math.max(0, s), dur);
    if (audio.current && !resume.current) audio.current.currentTime = v;
    at.current = v;
    setPos(v);
  };
  const toggle = () => {
    const a = audio.current;
    if (!a || !view) return;
    if (a.paused) {
      if (loop && sel && (a.currentTime < sel[0] || a.currentTime >= sel[1])) seek(sel[0]);
      a.play().catch((e) => setErr(errorText(e)));
    } else a.pause();
  };
  const pick = (n: number) => {
    const c = take.checks[n - 1];
    if (c && c.index !== variant) setVariant(c.index);
  };

  // Keyboard shortcuts; handlers read through a ref so the listener is installed once.
  const keys = useRef({ toggle, undo, redo, pick, clear: () => setSel(null) });
  keys.current = { toggle, undo, redo, pick, clear: () => setSel(null) };
  useEffect(() => {
    const typing = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      return tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA";
    };
    const down = (e: KeyboardEvent) => {
      if (typing(e)) return;
      const k = keys.current;
      const mod = e.ctrlKey || e.metaKey;
      const key = e.key.toLowerCase();
      if (e.key === " ") {
        e.preventDefault();
        if (!e.repeat) k.toggle();
      } else if (e.key === "Escape") k.clear();
      else if (mod && key === "z") {
        e.preventDefault();
        if (e.shiftKey) k.redo();
        else k.undo();
      } else if (mod && key === "y") {
        e.preventDefault();
        k.redo();
      } else if (!mod && !e.altKey && /^[1-4]$/.test(e.key)) k.pick(Number(e.key));
    };
    // Stop a focused button from also being "clicked" by the space bar.
    const up = (e: KeyboardEvent) => {
      if (e.key === " " && !typing(e)) e.preventDefault();
    };
    window.addEventListener("keydown", down);
    window.addEventListener("keyup", up);
    return () => {
      window.removeEventListener("keydown", down);
      window.removeEventListener("keyup", up);
    };
  }, []);

  // Follow the playhead while playing; wrap around the selection when looping.
  useEffect(() => {
    if (!playing) return;
    let raf = 0;
    const tick = () => {
      const a = audio.current;
      if (a && !resume.current) {
        if (loop && sel && a.currentTime >= sel[1]) a.currentTime = sel[0];
        at.current = a.currentTime;
        setPos(a.currentTime);
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [playing, loop, sel]);

  // Redraw on resize and on a light/dark switch.
  useEffect(() => {
    const c = canvas.current;
    if (!c) return;
    const ro = new ResizeObserver(() => setWidth(c.clientWidth));
    ro.observe(c);
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const bump = () => setScheme((n) => n + 1);
    mq.addEventListener("change", bump);
    return () => {
      ro.disconnect();
      mq.removeEventListener("change", bump);
    };
  }, []);
  useEffect(() => {
    if (canvas.current && shown) draw(canvas.current, shown, pos, sel, grid ? beats : [], onSpec ? spec : null);
  }, [shown, pos, sel, width, scheme, beats, grid, onSpec, spec]);

  const onLoaded = () => {
    const a = audio.current;
    const r = resume.current;
    resume.current = null;
    if (!a) return;
    a.currentTime = Math.min(at.current, a.duration || dur);
    at.current = a.currentTime;
    setPos(a.currentTime);
    if (r?.play) a.play().catch(() => {});
  };
  const onEnded = () => {
    const a = audio.current;
    if (a && loop && sel) {
      a.currentTime = sel[0];
      a.play().catch(() => {});
    }
  };

  const toSec = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    return (Math.min(Math.max(0, e.clientX - r.left), r.width) / (r.width || 1)) * dur;
  };
  const onDown = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    if (!shown || e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { s0: toSec(e), x0: e.clientX, moved: false };
  };
  const onMove = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    if (onSpec && spec) {
      const r = e.currentTarget.getBoundingClientRect();
      const fx = (e.clientX - r.left) / (r.width || 1);
      const fy = (e.clientY - r.top) / (r.height || 1);
      setProbe(t.spectrum.probe(fmtTime(fx * dur), fmtHz(hzAt(spec.spec, fy)), levelAt(spec, fx, fy)));
    }
    const d = drag.current;
    if (!d) return;
    if (onMasterSide || (!d.moved && Math.abs(e.clientX - d.x0) < 4)) return;
    d.moved = true;
    const s = snapTo(toSec(e));
    const s0 = snapTo(d.s0);
    setSel([Math.min(s0, s), Math.max(s0, s)]);
  };
  const onUp = (e: ReactPointerEvent<HTMLCanvasElement>) => {
    const d = drag.current;
    drag.current = null;
    if (!d) return;
    if (!d.moved) seek(toSec(e));
    else setSel((s) => (s && s[1] - s[0] >= 0.05 ? s : null));
  };

  const ready = !!view && !busy;
  const hasSel = ready && !!sel;
  const selGain = Number(selDb);
  const allGain = Number(allDb);
  const fi = Number(fadeIn);
  const fo = Number(fadeOut);
  const okFade = (s: number) => Number.isFinite(s) && s > 0 && s <= dur;
  const check = take.checks.find((c) => c.index === variant);

  return (
    <div className="editor">
      <div className="row editor-head">
        <h3>{t.editorTitle(take.title)}</h3>
        <button className="link" onClick={onClose}>
          {t.editClose}
        </button>
      </div>
      <Explain text={t.uiMode.explain.editor} />

      {take.checks.length > 1 && (
        <div className="chips" role="group" aria-label={t.variant(variant)}>
          {take.checks.map((c, n) => (
            <button
              key={c.index}
              className={`chip${c.index === variant ? " on" : ""}`}
              aria-pressed={c.index === variant}
              onClick={() => pick(n + 1)}
            >
              {c.stem ? (t.stems.names[c.stem] ?? c.stem) : t.variant(c.index)}
            </button>
          ))}
        </div>
      )}
      {check && (
        <div className="small-text editor-checks">
          <Issues issues={check.qc} />
        </div>
      )}

      <div className="wave-wrap">
      <canvas
        ref={canvas}
        className={`wave${onSpec ? " spec" : ""}`}
        role="img"
        tabIndex={0}
        aria-label={onSpec ? t.spectrum.label : t.waveformLabel}
        onPointerDown={onDown}
        onPointerMove={onMove}
        onPointerUp={onUp}
        onPointerCancel={() => (drag.current = null)}
        onPointerLeave={() => setProbe(null)}
        onDoubleClick={() => setSel(null)}
      />
      {!onMasterSide && view && ((pro && autoEdit) || vol) && (
        <AutomationLane
          points={vol ?? []}
          length={view.duration}
          editable={pro && autoEdit && ready}
          label={t.automation.lane}
          onCommit={(points) => commit(addOps(ops, [{ op: "volume", points }]))}
        />
      )}
      </div>
      {src && (
        <audio
          ref={audio}
          src={src}
          preload="auto"
          onLoadedMetadata={onLoaded}
          onPlay={() => setPlaying((playingNow.current = true))}
          onPause={() => setPlaying((playingNow.current = false))}
          onEnded={onEnded}
          onError={() => (resume.current = null)}
          onSeeked={() => {
            if (audio.current && !resume.current) setPos((at.current = audio.current.currentTime));
          }}
        />
      )}

      <div className="row transport">
        <button className="primary play" onClick={toggle} disabled={!view}>
          {playing ? t.pause : t.play}
        </button>
        <span className="mono">
          {fmtTime(pos)} / {fmtTime(dur)}
        </span>
        <label className="check">
          <input type="checkbox" checked={loop} onChange={(e) => setLoop(e.target.checked)} />
          {t.loopSelection}
        </label>
        <Pro>
          <span className="chips" role="group" aria-label={t.spectrum.view}>
            {(["wave", "spec"] as const).map((d) => (
              <button key={d} className={`chip${display === d ? " on" : ""}`} aria-pressed={display === d} onClick={() => setDisplay(d)}>
                {t.spectrum[d]}
              </button>
            ))}
          </span>
        </Pro>
        <span className="muted small-text mono">
          {t.selection} {sel ? `${fmtTime(sel[0])}–${fmtTime(sel[1])}（${(sel[1] - sel[0]).toFixed(1)} ${t.secUnit}）` : t.noSelection}
        </span>
      </div>
      {onSpec && (
        <div className="muted small-text mono spec-readout" aria-live="polite">
          {specKey !== specFor
            ? t.spectrum.loading
            : (probe ?? (spec && t.spectrum.scale(spec.spec.db_floor, fmtHz(spec.spec.f_min), fmtHz(spec.spec.f_max))))}
        </div>
      )}

      {view && (
        <div className="chips small-text">
          <span className="muted">
            {t.lengthLabel} <span className="mono">{fmtTime(view.duration)}</span>
            {Math.abs(view.source_duration - view.duration) > 0.05 && `（${t.originalLength(fmtTime(view.source_duration))}）`}
          </span>
          {view.peak_db > 0 ? (
            <span className="chip warn">{t.clipWarn(view.peak_db)}</span>
          ) : (
            <span className="muted">{t.samplePeak(view.peak_db)}</span>
          )}
          {busy && <span className="muted">{t.rendering}</span>}
        </div>
      )}
      {view && (
        <div className="chips small-text music-readout">
          {musicBusy && !music ? (
            <span className="muted">{t.musical.detecting}</span>
          ) : music && (music.bpm != null || music.keys.length) ? (
            <>
              {music.bpm != null && <span className="mono">{t.musical.bpm(music.bpm, music.beat_strength)}</span>}
              {music.keys[0] && <span className="mono">{t.musical.key(music.keys[0].key, music.keys[0].r, music.keys[1])}</span>}
            </>
          ) : (
            <span className="muted">{t.musical.none}</span>
          )}
          <span className="muted">{t.musical.spec(take.bpm, take.key)}</span>
          {!!music?.beats.length && pro && (
            <>
              <label className="check">
                <input type="checkbox" checked={grid} onChange={(e) => setGrid(e.target.checked)} />
                {t.musical.grid}
              </label>
              <label className="check">
                <input type="checkbox" checked={snap} onChange={(e) => setSnap(e.target.checked)} />
                {t.musical.snap}
              </label>
            </>
          )}
        </div>
      )}

      <div className="row tools">
        <button disabled={!hasSel} onClick={() => sel && (commit(addOps(ops, [{ op: "delete", start: sel[0], end: sel[1] }])), setSel(null))}>
          {t.deleteSel}
        </button>
        <button disabled={!hasSel} onClick={() => sel && commit(addOps(ops, [{ op: "silence", start: sel[0], end: sel[1] }]))}>
          {t.silenceSel}
        </button>
        <span className="field">
          <label htmlFor="ed-sel-db">{t.selGain}</label>
          <input id="ed-sel-db" type="number" step="0.5" min={GAIN_MIN} max={GAIN_MAX} value={selDb} onChange={(e) => setSelDb(e.target.value)} />
          {t.dbUnit}
          <button
            disabled={!hasSel || !okGain(selGain)}
            onClick={() => sel && commit(addOps(ops, [{ op: "gain", db: selGain, start: sel[0], end: sel[1] }]))}
          >
            {t.apply}
          </button>
        </span>
      </div>
      <div className="row tools">
        <span className="field">
          <label htmlFor="ed-fi">{t.fadeIn}</label>
          <input id="ed-fi" type="number" step="0.5" min="0" value={fadeIn} onChange={(e) => setFadeIn(e.target.value)} />
          {t.secUnit}
          <button disabled={!ready || !okFade(fi)} onClick={() => commit(addOps(ops, [{ op: "fade_in", secs: fi }]))}>
            {t.apply}
          </button>
        </span>
        <span className="field">
          <label htmlFor="ed-fo">{t.fadeOut}</label>
          <input id="ed-fo" type="number" step="0.5" min="0" value={fadeOut} onChange={(e) => setFadeOut(e.target.value)} />
          {t.secUnit}
          <button disabled={!ready || !okFade(fo)} onClick={() => commit(addOps(ops, [{ op: "fade_out", secs: fo }]))}>
            {t.apply}
          </button>
        </span>
        <span className="field">
          <label htmlFor="ed-all-db">{t.wholeGain}</label>
          <input id="ed-all-db" type="number" step="0.5" min={GAIN_MIN} max={GAIN_MAX} value={allDb} onChange={(e) => setAllDb(e.target.value)} />
          {t.dbUnit}
          <button
            disabled={!ready || !okGain(allGain)}
            onClick={() => commit(addOps(ops, [{ op: "gain", db: allGain, start: null, end: null }]))}
          >
            {t.apply}
          </button>
        </span>
      </div>

      <Pro>
      <div className="row tools">
        <span className="field">
          <span>{t.automation.title}</span>
          <button
            className={autoEdit ? "primary" : ""}
            aria-pressed={autoEdit}
            disabled={!view || onMasterSide}
            onClick={() => (setAutoEdit(!autoEdit), setSel(null))}
          >
            {autoEdit ? t.automation.done : t.automation.edit}
          </button>
          <button disabled={!ready || !vol} onClick={() => commit(addOps(ops, [{ op: "volume", points: [] }]))}>
            {t.automation.clear}
          </button>
          {vol && <span className="muted small-text">{t.automation.points(vol.length)}</span>}
        </span>
      </div>
      {autoEdit && <p className="muted small-text">{t.automation.hint}</p>}
      </Pro>

      <div className="row">
        <button onClick={undo} disabled={!view || hist.at === 0}>
          {t.undo}
        </button>
        <button onClick={redo} disabled={!view || hist.at >= hist.stack.length - 1}>
          {t.redo}
        </button>
        <button onClick={() => (setSel(null), commit([]))} disabled={!view || ops.length === 0}>
          {t.resetAll}
        </button>
      </div>
      <div className="chips small-text op-list" aria-live="polite">
        {ops.length === 0 ? (
          <span className="muted">{t.noEdits}</span>
        ) : (
          ops.map((o, n) => (
            <span key={n} className="chip op">
              {n + 1}. {opText(o)}
            </span>
          ))
        )}
      </div>

      <details className="tone-section">
        <summary>
          <h4>{t.versions.title}</h4>
        </summary>
        <Explain text={t.uiMode.explain.versions} />
        <Versions
          reloadKey={`${take.id}:${variant}`}
          disabled={!ready}
          load={() => invoke<VersionInfo[]>("edit_versions", { id: take.id, variant })}
          save={(label, auto) => invoke("edit_save_version", { id: take.id, variant, ops, label, auto })}
          restore={async (n) => commit(await invoke<EditOp[]>("edit_version", { id: take.id, variant, n }))}
          remove={(n) => invoke("edit_delete_version", { id: take.id, variant, n })}
          summary={(v) => t.versions.editSummary(v.summary?.edits ?? 0)}
        />
      </details>

      <details className="tone-section">
        <summary>
          <h4>{t.ai.title}</h4>
        </summary>
        <Explain text={t.uiMode.explain.ai} />
        <AiEdit take={take} variant={variant} ops={ops} sel={onMasterSide ? null : sel} disabled={!ready} />
      </details>

      <details className="tone-section">
        <summary>
          <h4>{t.stems.title}</h4>
        </summary>
        <Explain text={t.uiMode.explain.stems} />
        <Stems take={take} variant={variant} ops={ops} disabled={!ready} onDone={onTakesChanged} />
        <Pro>
          <FineSep take={take} variant={variant} ops={ops} disabled={!ready} onDone={onTakesChanged} />
        </Pro>
      </details>

      <details className="tone-section">
        <summary>
          <h4>{t.addTrack.title}</h4>
        </summary>
        <Explain text={t.uiMode.explain.addTrack} />
        <AddTrack source={{ take, variant, ops }} duration={view?.duration ?? 0} disabled={!ready} />
      </details>

      <details className="tone-section">
        <summary>
          <h4>{t.accomp.title}</h4>
        </summary>
        <Explain text={t.uiMode.explain.accomp} />
        <Accomp source={{ take, variant, ops }} duration={view?.duration ?? 0} disabled={!ready} />
      </details>

      <details className="tone-section">
        <summary>
          <h4>{t.midiOut.title}</h4>
        </summary>
        <Explain text={t.uiMode.explain.midiOut} />
        <Transcribe take={take} disabled={!ready} />
      </details>

      <Pro>
      <details className="tone-section">
        <summary>
          <h4>{t.plug.title}</h4>
          <span className="muted small-text">{chainOf(ops).length ? opText({ op: "plugins", chain: chainOf(ops) }) || t.plug.allBypassed : t.plug.none}</span>
        </summary>
        <PluginChain key={`plug-${take.id}-${variant}`} value={chainOf(ops)} disabled={!ready} onChange={(c) => commit(withChain(ops, c))} />
        <p className="muted small-text">{t.plug.editHint}</p>
      </details>
      </Pro>

      <details className="tone-section" open={toneOpen} onToggle={(e) => setToneOpen(e.currentTarget.open)}>
        <summary>
          <h4>{t.tone.title}</h4>
          <span className="muted small-text">{eq ? opText({ op: "eq", ...eq }) : t.tone.off}</span>
        </summary>
        <Explain text={t.uiMode.explain.tone} />
        <ToneEditor value={eq} presets={tones} disabled={!ready} onCommit={(eq) => commit(withEq(ops, eq))}>
          {view && <p className="muted small-text">{t.tone.hf(view.hf_pct, view.source_hf_pct)}</p>}
        </ToneEditor>
        <p className="muted small-text">{t.tone.hint}</p>
      </details>

      <Pro>
      <details className="tone-section" open={fx ? true : undefined}>
        <summary>
          <h4>{t.fx.title}</h4>
          <span className="muted small-text">{fx ? opText({ op: "fx", ...fx }) : t.fx.none}</span>
        </summary>
        <EffectsEditor value={fx} bpm={music?.bpm ?? take.bpm} disabled={!ready} idPrefix="ed-fx" onCommit={(f) => commit(withFx(ops, f))} />
        <p className="muted small-text">{t.fx.hint}</p>
      </details>
      </Pro>
      {!pro && (fx || chainOf(ops).length > 0 || vol) && (
        <p className="muted small-text">
          {t.uiMode.hiddenActive([fx && t.uiMode.hiddenParts.fx, chainOf(ops).length > 0 && t.uiMode.hiddenParts.plugins, vol && t.uiMode.hiddenParts.automation].filter(Boolean).join("、"))}
        </p>
      )}

      <MasterPanel
        presets={presets}
        sel={master}
        onSel={(m) => {
          if (m && !master) setListen("master");
          if (!m) setListen("edit");
          onMaster(m);
        }}
        view={mastered.view}
        busy={mastered.busy}
        err={mastered.err}
        listen={listen}
        onListen={(l) => {
          if (l === "master") (setSel(null), setAutoEdit(false));
          setListen(l);
        }}
        onFix={(fix) => (setSel(null), commit(addOps(ops, fix)))}
        disabled={!ready}
      />

      {err && <p className="error small-text">{err}</p>}
      <p className="muted small-text hint">{onMasterSide ? `${t.master.selectInEdit} · ${t.editHint}` : t.editHint}</p>
    </div>
  );
}
