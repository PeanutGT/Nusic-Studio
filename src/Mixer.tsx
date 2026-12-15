import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { fmtTime } from "./editText";
import AutomationLane from "./Automation";
import { eqSummary, isActive } from "./eq";
import Versions from "./Versions";
import { t } from "./i18n";
import { Explain, Pro, useMode } from "./mode";
import EffectsEditor, { fxActive, fxSummary } from "./Effects";
import ChordTrack from "./Chords";

import Accomp from "./Accomp";
import AddTrack from "./AddTrack";
import Perform from "./Perform";
import PianoRoll, { pickMidi, pickScore, saveMidi, saveScore, useSoundFonts } from "./PianoRoll";
import PluginChain from "./Plugins";
import Recorder from "./Recorder";
import ToneEditor from "./Tone";
import MixHints from "./MixHints";
import {
  errorText,
  type LoudnessPreset,
  type Mix,
  type MixClip,
  type MixClipView,
  type MixExport,
  type MixSummary,
  type MixTrack,
  type MixView,
  type Take,
  type MidiPart,
  type MixTempo,
  type Musical,
  type KeyInfo,
  type HintEdit,
  type PerformSettled,
  type Recorded,
  type TonePreset,
  type VersionInfo,
} from "./types";

const MAX_TRACKS = 8;
const TRACK_DB: [number, number] = [-60, 12];
const CLIP_DB: [number, number] = [-60, 24];
/** Clip moves snap to this many seconds. */
const SNAP = 0.05;
const snapFine = (s: number) => Math.max(0, Math.round(s / SNAP) * SNAP);
const METERS = [2, 3, 4, 5, 6, 7, 12];
const clamp = (x: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, x));

const newTrack = (n: number): MixTrack => ({ name: t.mix.defaultTrack(n), gain_db: 0, pan: 0, mute: false, solo: false, clips: [] });
const newMidiTrack = (n: number, part?: MidiPart, name?: string): MixTrack => ({
  name: name || t.midi.defaultTrack(n),
  gain_db: 0,
  pan: 0,
  mute: false,
  solo: false,
  clips: [],
  midi: part ?? { program: 0, drums: false, notes: [] },
});
/** Anything to play: audio clips or MIDI notes. */
const hasClips = (m: Mix) => m.tracks.some((tr) => tr.clips.length > 0 || (tr.midi?.notes.length ?? 0) > 0);
const DEFAULT_TEMPO: MixTempo = { bpm: 120, beats_per_bar: 4, offset: 0 };
const sameSource = (a: MixClip, b: MixClip) => a.take === b.take && a.variant === b.variant && a.offset === b.offset && a.length === b.length;

type ClipRef = { track: number; clip: number };
/** A drag from the library (a variant) or of a clip already on the timeline. */
type Drag =
  | { kind: "lib"; take: string; variant: number; label: string; x: number; y: number; moved: boolean }
  | { kind: "clip"; ref: ClipRef; x0: number; start0: number; start: number; over: number; moved: boolean };

/** A MIDI track's notes drawn small in its lane, on the mix timeline. */
function MidiMini({ part, tempo, pps }: { part: MidiPart; tempo: MixTempo; pps: number }) {
  if (!part.notes.length) return <span className="midi-empty small-text muted">{t.midi.tag}</span>;
  const lo = Math.min(...part.notes.map((n) => n.pitch));
  const hi = Math.max(...part.notes.map((n) => n.pitch));
  const span = Math.max(12, hi - lo + 1);
  const beat = 60 / tempo.bpm;
  return (
    <div className="midi-mini" aria-hidden>
      {part.notes.map((n, i) => (
        <span
          key={i}
          style={{ left: (tempo.offset + n.start * beat) * pps, width: Math.max(1, n.length * beat * pps), top: `${(1 - (n.pitch - lo + 1) / span) * 88 + 6}%` }}
        />
      ))}
      <span className="midi-tag small-text">{t.midi.tag}</span>
    </div>
  );
}

/** Waveform of one clip with its fades shaded; `peaks` covers exactly what the clip plays. */
function ClipWave({ view }: { view: MixClipView | null }) {
  const ref = useRef<HTMLCanvasElement>(null);
  const [w, setW] = useState(0);
  useEffect(() => {
    const c = ref.current;
    if (!c) return;
    const ro = new ResizeObserver(() => setW(c.clientWidth));
    ro.observe(c);
    return () => ro.disconnect();
  }, []);
  useEffect(() => {
    const c = ref.current;
    if (!c || !view || !w) return;
    const dpr = window.devicePixelRatio || 1;
    const h = c.clientHeight;
    c.width = Math.round(w * dpr);
    c.height = Math.round(h * dpr);
    const g = c.getContext("2d");
    if (!g) return;
    g.setTransform(dpr, 0, 0, dpr, 0, 0);
    g.clearRect(0, 0, w, h);
    const fg = getComputedStyle(c).getPropertyValue("--fg").trim() || "#888";
    const p = view.peaks;
    const n = p.length;
    const mid = h / 2;
    g.fillStyle = fg;
    g.globalAlpha = 0.38;
    for (let i = 0; i < w && n; i++) {
      const b0 = Math.floor((i / w) * n);
      const b1 = Math.max(b0 + 1, Math.floor(((i + 1) / w) * n));
      let lo = 0;
      let hi = 0;
      for (let b = b0; b < b1 && b < n; b++) {
        lo = Math.min(lo, p[b][0]);
        hi = Math.max(hi, p[b][1]);
      }
      const top = mid - Math.min(1, hi) * (mid - 2);
      const bot = mid - Math.max(-1, lo) * (mid - 2);
      g.fillRect(i, top, 1, Math.max(1, bot - top));
    }
    // fades: a ramp line from the corner, like most editors draw them
    const len = view.length || 1;
    g.globalAlpha = 0.9;
    g.strokeStyle = fg;
    g.lineWidth = 1;
    if (view.fade_in > 0) {
      g.beginPath();
      g.moveTo(0, h);
      g.lineTo((view.fade_in / len) * w, 0);
      g.stroke();
    }
    if (view.fade_out > 0) {
      g.beginPath();
      g.moveTo(w - (view.fade_out / len) * w, 0);
      g.lineTo(w, h);
      g.stroke();
    }
  }, [view, w]);
  return <canvas ref={ref} className="clip-wave" aria-hidden="true" />;
}

/** Slider with its value as text beside it; reports every move and when the move ends. */
function Slider({
  label,
  value,
  min,
  max,
  step,
  text,
  onChange,
  onReset,
}: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  text: string;
  onChange: (v: number) => void;
  onReset: () => void;
}) {
  return (
    <label className="mslider" title={label} onDoubleClick={onReset}>
      <span className="sr-only">{label}</span>
      <input type="range" min={min} max={max} step={step} value={value} onChange={(e) => onChange(Number(e.target.value))} />
      <span className="mono small-text">{text}</span>
    </label>
  );
}

/** Number field that commits on blur or Enter, so typing "1." does not jump around. */
function Num({ id, value, min, max, step, onCommit }: { id: string; value: number; min?: number; max?: number; step: number; onCommit: (v: number) => void }) {
  const [draft, setDraft] = useState(String(value));
  useEffect(() => setDraft(String(Math.round(value * 100) / 100)), [value]);
  const commit = () => {
    const v = Number(draft);
    if (Number.isFinite(v) && v !== value) onCommit(clamp(v, min ?? -Infinity, max ?? Infinity));
    else setDraft(String(Math.round(value * 100) / 100));
  };
  return (
    <input
      id={id}
      type="number"
      step={step}
      min={min}
      max={max}
      value={draft}
      onChange={(e) => setDraft(e.target.value)}
      onBlur={commit}
      onKeyDown={(e) => e.key === "Enter" && commit()}
    />
  );
}

/** Arrange take variants on 1–8 tracks, balance them and export the mix and per-track stems. */
/** Track settings that beginner mode hides but still render (H1), as a readable list. */
const hiddenOn = (tr: MixTrack): string =>
  [fxActive(tr.fx) && t.uiMode.hiddenParts.fx, tr.plugins?.length && t.uiMode.hiddenParts.plugins, tr.automation?.length && t.uiMode.hiddenParts.automation]
    .filter(Boolean)
    .join("、");

export default function Mixer({
  takes,
  presets,
  tones,
  focus,
  onTakesChanged,
}: {
  takes: Take[];
  presets: LoudnessPreset[];
  tones: TonePreset[];
  /** Open this mix instead of the newest (H3: the guided flow's mix). */
  focus?: { id: string } | null;
  /** A new take was made here (a recording): the library should reload. */
  onTakesChanged?: () => void;
}) {
  const eqPanel = useRef<HTMLDivElement>(null);
  const [list, setList] = useState<MixSummary[] | null>(null);
  const [hist, setHist] = useState<{ stack: Mix[]; at: number; tag: string } | null>(null);
  const [view, setView] = useState<{ mix: Mix; view: MixView } | null>(null);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [selTrack, setSelTrack] = useState(0);
  const [selClip, setSelClip] = useState<ClipRef | null>(null);
  // H1: beginner mode hides track effects, plugins and automation drawing; the mix is unchanged.
  const { pro } = useMode();
  const [drag, setDrag] = useState<Drag | null>(null);
  const [laneW, setLaneW] = useState(600);
  const [pos, setPos] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [exportName, setExportName] = useState("");
  const [stems, setStems] = useState(true);
  const [exporting, setExporting] = useState(false);
  const [exportNote, setExportNote] = useState("");
  const audio = useRef<HTMLAudioElement>(null);
  const lanes = useRef<HTMLDivElement>(null);
  /** The track whose volume automation is being drawn (E5). */
  const [autoTrack, setAutoTrack] = useState<number | null>(null);
  const req = useRef(0);
  const at = useRef(0);
  const resume = useRef<{ play: boolean } | null>(null);
  const playingNow = useRef(false);
  const span = useRef(30);

  const mix = hist ? hist.stack[hist.at] : null;
  // ---- tempo, grid, loop (E6b) ----
  const [showGrid, setShowGrid] = useState(true);
  const [snapBeat, setSnapBeat] = useState(true);
  const [click, setClick] = useState(false);
  const [detecting, setDetecting] = useState(false);
  const [loopDraft, setLoopDraft] = useState<[number, number] | null>(null);
  const [bankRev, setBankRev] = useState(0);
  const bank = useSoundFonts(() => setBankRev((n) => n + 1));
  const [note, setNote] = useState("");
  const [performRev, setPerformRev] = useState(0);
  const rulerDrag = useRef<{ x0: number; s0: number; moved: boolean } | null>(null);
  // ---- key and chord track (H2) ----
  const [keyInfo, setKeyInfo] = useState<KeyInfo | null>(null);
  const mixKey = mix?.key ?? null;
  useEffect(() => {
    let live = true;
    if (!mixKey) setKeyInfo(null);
    else invoke<KeyInfo>("chord_key_info", { key: mixKey }).then((k) => live && setKeyInfo(k), () => live && setKeyInfo(null));
    return () => {
      live = false;
    };
  }, [mixKey]);
  const tempo = mix?.tempo ?? null;
  const beatLen = tempo ? 60 / tempo.bpm : 0;
  const loopRange = loopDraft ?? mix?.loop ?? null;
  /** Snap a time to the nearest beat (when a tempo is set and snapping is on), else to 0.05 s. */
  const snap = (s: number) => {
    if (!tempo || !snapBeat) return snapFine(s);
    let v = tempo.offset + Math.round((s - tempo.offset) / beatLen) * beatLen;
    while (v < 0) v += beatLen;
    return Math.round(v * 1000) / 1000;
  };
  const takeById = useMemo(() => new Map(takes.map((tk) => [tk.id, tk])), [takes]);

  const refreshList = useCallback(() => {
    invoke<MixSummary[]>("mix_list").then(setList, (e) => setErr(errorText(e)));
  }, []);
  useEffect(refreshList, [refreshList]);

  const open = useCallback(async (id: string) => {
    setErr("");
    setView(null);
    setSelClip(null);
    setSelTrack(0);
    setExportNote("");
    try {
      const m = await invoke<Mix>("mix_get", { id });
      setHist({ stack: [m], at: 0, tag: "" });
      setExportName(m.name);
    } catch (e) {
      setErr(errorText(e));
    }
  }, []);
  // Open the asked-for mix, else the newest once the list arrives.
  const opened = useRef(false);
  useEffect(() => {
    if (!focus) return;
    opened.current = true;
    open(focus.id);
  }, [focus, open]);
  useEffect(() => {
    if (!opened.current && list && list.length > 0) {
      opened.current = true;
      open(list[0].id);
    }
  }, [list, open]);

  const create = async () => {
    try {
      const m = await invoke<Mix>("mix_save", {
        mix: { id: "", name: t.mix.defaultName((list?.length ?? 0) + 1), tracks: [newTrack(1), newTrack(2)], master: null },
      });
      opened.current = true;
      refreshList();
      setHist({ stack: [m], at: 0, tag: "" });
      setView(null);
      setSelClip(null);
      setExportName(m.name);
      setExportNote("");
    } catch (e) {
      setErr(errorText(e));
    }
  };
  const duplicate = async () => {
    if (!mix) return;
    try {
      const m = await invoke<Mix>("mix_save", { mix: { ...mix, id: "", name: t.versions.copyName(mix.name) } });
      refreshList();
      setHist({ stack: [m], at: 0, tag: "" });
      setView(null);
      setSelClip(null);
      setExportName(m.name);
      setExportNote("");
    } catch (e) {
      setErr(errorText(e));
    }
  };
  const remove = async () => {
    if (!mix || !window.confirm(t.mix.deleteConfirm)) return;
    await invoke("mix_delete", { id: mix.id }).catch((e) => setErr(errorText(e)));
    setHist(null);
    setView(null);
    const l = await invoke<MixSummary[]>("mix_list").catch(() => []);
    setList(l);
    if (l.length) open(l[0].id);
  };

  /** Change the mix. Changes with the same `tag` in a row (one slider drag) are one undo step. */
  const change = (fn: (m: Mix) => Mix, tag = "") => {
    setHist((h) => {
      if (!h) return h;
      const next = fn(structuredClone(h.stack[h.at]));
      if (tag && tag === h.tag && h.at > 0) {
        const stack = h.stack.slice(0, h.at + 1);
        stack[h.at] = next;
        return { stack, at: h.at, tag };
      }
      return { stack: [...h.stack.slice(0, h.at + 1), next], at: h.at + 1, tag };
    });
  };
  const track = (i: number, fn: (tr: MixTrack) => void, tag = "") =>
    change((m) => {
      fn(m.tracks[i]);
      return m;
    }, tag);
  /** H4: a measured suggestion's edit, as one ordinary (undoable) change. */
  const applyHint = (e: HintEdit) =>
    change((m) => {
      if (e.kind === "eq") m.tracks[e.track].eq = e.eq;
      else for (const c of e.changes) m.tracks[c.track].gain_db = c.to_db;
      return m;
    });
  const undo = () => hist && hist.at > 0 && setHist({ ...hist, at: hist.at - 1, tag: "" });
  const redo = () => hist && hist.at < hist.stack.length - 1 && setHist({ ...hist, at: hist.at + 1, tag: "" });

  // Render (and save) a moment after the last change; stale replies are dropped.
  useEffect(() => {
    if (!mix) return;
    const n = ++req.current;
    const timer = window.setTimeout(async () => {
      setBusy(true);
      try {
        if (!hasClips(mix)) {
          await invoke("mix_save", { mix });
          if (n === req.current) setView(null);
        } else {
          const v = await invoke<MixView>("mix_render", { mix, click: click && !!mix.tempo });
          if (n === req.current) {
            setView({ mix, view: v });
            setErr("");
          }
        }
      } catch (e) {
        if (n === req.current) setErr(errorText(e));
      } finally {
        if (n === req.current) setBusy(false);
      }
    }, 250);
    return () => window.clearTimeout(timer);
  }, [mix, click, bankRev]); // eslint-disable-line react-hooks/exhaustive-deps
  // AI performances (G1): while some are queued, place the finished ones as new tracks.
  const mixRef = useRef(mix);
  mixRef.current = mix;
  const pendingJobs = (mix?.pending ?? []).map((p) => p.job).join(",");
  useEffect(() => {
    if (!mix || !pendingJobs) return;
    let live = true;
    const poll = async () => {
      const cur = mixRef.current;
      if (!cur?.pending?.length) return;
      const settled = await invoke<PerformSettled[]>("perform_settle", { mix: cur }).catch(() => [] as PerformSettled[]);
      if (!live || !settled.length) return;
      const done = new Set(settled.map((x) => x.job));
      // a G3 accompaniment brings several tracks (its stems): place whole results while they fit
      let room = MAX_TRACKS - (mixRef.current?.tracks.length ?? MAX_TRACKS);
      const fits: PerformSettled[] = [];
      for (const x of settled) {
        const n = x.track ? 1 + (x.more?.length ?? 0) : 0;
        if (n > 0 && n <= room) {
          fits.push(x);
          room -= n;
        }
      }
      const notes = settled.filter((x) => !fits.includes(x)).map((x) => t.perform.dropped(x.name, x.reason ?? t.perform.room(0)));
      change((m) => ({
        ...m,
        tracks: [...m.tracks, ...fits.flatMap((x) => [x.track!, ...(x.more ?? [])])].slice(0, Math.max(m.tracks.length, MAX_TRACKS)),
        pending: (m.pending ?? []).filter((p) => !done.has(p.job)),
      }));
      const played = fits.filter((x) => !x.add && !x.accomp).map((x) => x.name);
      const added = fits.filter((x) => x.add).map((x) => x.name);
      const accomps = fits.filter((x) => x.accomp);
      const accompTracks = accomps.flatMap((x) => [x.track!, ...(x.more ?? [])].map((tr) => tr.name));
      const accompNotes = accomps.flatMap((x) => [
        x.full_only ? t.accomp.fullOnly(x.name) : "",
        x.accomp_measures?.silent.length ? t.accomp.silent(x.accomp_measures.silent.map((s) => t.stems.names[s] ?? s).join("、")) : "",
      ]);
      setNote(
        [played.length ? t.perform.placed(played) : "", added.length ? t.addTrack.placed(added) : "", accompTracks.length ? t.accomp.placed(accompTracks) : "", ...accompNotes, ...notes]
          .filter(Boolean)
          .join("；"),
      );
      setPerformRev((n) => n + 1);
      if (settled.some((x) => x.take)) onTakesChanged?.();
    };
    void poll();
    const id = window.setInterval(poll, 3000);
    return () => {
      live = false;
      window.clearInterval(id);
    };
  }, [mix?.id, pendingJobs]); // eslint-disable-line react-hooks/exhaustive-deps
  // Keep the project list's names fresh.
  const mixName = mix?.name;
  useEffect(() => {
    const id = window.setTimeout(refreshList, 600);
    return () => window.clearTimeout(id);
  }, [mixName, refreshList]);

  /** What one clip plays, from the latest render when the clip is unchanged since. */
  const clipView = (ti: number, ci: number): MixClipView | null => {
    const c = mix?.tracks[ti]?.clips[ci];
    const rc = view?.mix.tracks[ti]?.clips[ci];
    if (!c || !rc || !sameSource(c, rc)) return null;
    return view.view.clips[ti]?.[ci] ?? null;
  };
  const clipLen = (ti: number, ci: number) => {
    const c = mix!.tracks[ti].clips[ci];
    const v = clipView(ti, ci);
    if (v?.found) return v.length;
    return c.length ?? Math.max(1, (takeById.get(c.take)?.duration ?? 30) - c.offset);
  };

  // Timeline scale: the whole mix fits the lane width, with room to drag past the end.
  const end = mix ? Math.max(0, ...mix.tracks.flatMap((tr, ti) => tr.clips.map((c, ci) => c.start + clipLen(ti, ci)))) : 0;
  if (!drag) span.current = Math.max(30, Math.ceil((Math.max(end, view?.view.duration ?? 0) * 1.25) / 10) * 10);
  const pps = laneW / span.current;

  useEffect(() => {
    const el = lanes.current;
    if (!el) return;
    const ro = new ResizeObserver(() => {
      const lane = el.querySelector<HTMLElement>(".lane");
      if (lane) setLaneW(lane.clientWidth);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [mix?.id, mix?.tracks.length]);

  // ---- playback ----
  const src = view ? convertFileSrc(view.view.preview) : null;
  const dur = view?.view.duration ?? 0;
  const lastSrc = useRef<string | null>(null);
  useLayoutEffect(() => {
    if (lastSrc.current && src && lastSrc.current !== src) resume.current ??= { play: playingNow.current };
    lastSrc.current = src;
  }, [src]);
  const seek = (s: number) => {
    const v = clamp(s, 0, dur);
    if (audio.current && !resume.current) audio.current.currentTime = v;
    at.current = v;
    setPos(v);
  };
  const loopSet = mix?.loop ?? null;
  const toggle = () => {
    const a = audio.current;
    if (!a) return;
    if (a.paused) {
      // with a loop region, play starts inside it
      if (loopSet && (a.currentTime < loopSet[0] || a.currentTime >= loopSet[1])) a.currentTime = loopSet[0];
      a.play().catch((e) => setErr(errorText(e)));
    } else a.pause();
  };
  useEffect(() => {
    if (!playing) return;
    let raf = 0;
    const tick = () => {
      const a = audio.current;
      if (a && !resume.current) {
        if (loopSet && a.currentTime >= Math.min(loopSet[1], a.duration || Infinity) - 0.01 && a.currentTime >= loopSet[0]) a.currentTime = loopSet[0];
        setPos((at.current = a.currentTime));
      }
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(raf);
  }, [playing, loopSet?.[0], loopSet?.[1]]); // eslint-disable-line react-hooks/exhaustive-deps

  /** Tempo from the selected clip (or the earliest one): its detected BPM, first beat = a bar start. */
  const detectTempo = async () => {
    if (!mix) return;
    const all = mix.tracks.flatMap((tr, ti) => tr.clips.map((c, ci) => ({ c, ti, ci })));
    const pickd = (selClip && all.find((x) => x.ti === selClip.track && x.ci === selClip.clip)) || [...all].sort((a, b) => a.c.start - b.c.start)[0];
    if (!pickd) return;
    setDetecting(true);
    try {
      const m = await invoke<Musical>("music_analyze", { id: pickd.c.take, variant: pickd.c.variant, ops: null });
      if (!m.bpm) {
        setErr(t.mix.tempo.noBpm);
        return;
      }
      const bpm = Math.round(m.bpm * 10) / 10;
      const beats = tempo?.beats_per_bar ?? 4;
      const bar = (60 / bpm) * beats;
      const first = m.beats.find((b) => b >= pickd.c.offset) ?? m.beats[0] ?? 0;
      const at0 = pickd.c.start + (first - pickd.c.offset);
      const offset = Math.round((((at0 % bar) + bar) % bar) * 1000) / 1000;
      change((x) => ({ ...x, tempo: { bpm, beats_per_bar: beats, offset } }));
      setErr("");
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setDetecting(false);
    }
  };
  /**
   * Put imported parts into the mix as one change: the selected empty MIDI track takes the first
   * part, the rest get new tracks; a mix without a tempo takes the file's (and its bar length).
   * Returns how many parts did not fit.
   */
  const placeParts = (ti: number, parts: [string, MidiPart][], bpm: number | null, beatsPerBar: number | null, extra?: (m: Mix) => void) => {
    let skipped = 0;
    change((m) => {
      const rest = [...parts];
      const tr = m.tracks[ti];
      if (tr?.midi && tr.midi.notes.length === 0 && rest.length) {
        const [name, part] = rest.shift()!;
        tr.midi = { ...part, soundfont: tr.midi.soundfont ?? null };
        if (tr.name === t.midi.defaultTrack(ti + 1) || !tr.name) tr.name = name;
      }
      for (const [name, part] of rest) {
        if (m.tracks.length >= MAX_TRACKS) skipped++;
        else m.tracks.push(newMidiTrack(m.tracks.length + 1, part, name));
      }
      if (!m.tempo && bpm) m.tempo = { bpm: Math.round(bpm * 100) / 100, beats_per_bar: beatsPerBar ?? 4, offset: 0 };
      extra?.(m);
      return m;
    });
    return skipped;
  };
  /** Import a .mid: the selected empty MIDI track takes the first part, the rest get new tracks. */
  const importMidi = async (ti: number) => {
    try {
      const r = await pickMidi();
      if (!r || !mix) return;
      let chordsIn = 0;
      const skipped = placeParts(ti, r.parts, r.bpm, null, (m) => {
        // chord markers (H2) fill an empty chord track
        if (r.chords.length && !m.chords?.length) {
          m.chords = r.chords;
          chordsIn = r.chords.length;
        }
      });
      setNote([t.midi.imported(r.parts.length, r.bpm), skipped ? t.midi.tooMany(skipped) : "", chordsIn ? t.midi.chordsImported(chordsIn) : ""].filter(Boolean).join("；"));
    } catch (e) {
      setErr(errorText(e));
    }
  };
  /** Import a MusicXML score (G5), like a .mid; the first key signature fills an unset mix key. */
  const importScore = async (ti: number) => {
    try {
      const r = await pickScore();
      if (!r || !mix) return;
      const at = (beat: number) => {
        const bpb = mix.tempo?.beats_per_bar ?? r.beats_per_bar ?? 4;
        return t.score.at(Math.floor(beat / bpb + 1e-9) + 1, beat - Math.floor(beat / bpb + 1e-9) * bpb);
      };
      const keySet = !mix.key && r.key ? r.key : null;
      const skipped = placeParts(ti, r.parts, r.bpm, r.beats_per_bar, (m) => {
        if (keySet) m.key = keySet;
      });
      const first = r.times[0];
      setNote(
        [
          t.score.imported(r.parts.length, r.title, r.bpm),
          mix.tempo && r.bpm && Math.abs(mix.tempo.bpm - r.bpm) > 0.005 ? t.score.keptTempo(mix.tempo.bpm, r.bpm) : "",
          r.tempos.length > 1 ? t.score.tempoChanges(r.tempos.length - 1) : "",
          first && r.beats_per_bar == null && !mix.tempo ? t.score.oddMeter(`${first.beats}/${first.beat_type}`) : "",
          r.times.length > 1 ? t.score.timeChanges(r.times.map((x) => `${at(x.beat)} ${x.beats}/${x.beat_type}`).join("、")) : "",
          r.keys.length > 1 ? t.score.keyChanges(r.keys.map((k) => `${at(k.beat)} ${k.key}`).join("、")) : "",
          keySet ? t.score.keySet(keySet) : "",
          r.pickup_pad > 0 ? t.score.pickup(r.pickup_pad) : "",
          r.skipped.grace || r.skipped.cue ? t.score.skipped(r.skipped.grace, r.skipped.cue) : "",
          r.skipped.over_limit ? t.score.overLimit(r.skipped.over_limit) : "",
          skipped ? t.midi.tooMany(skipped) : "",
        ]
          .filter(Boolean)
          .join("；"),
      );
    } catch (e) {
      setErr(errorText(e));
    }
  };
  const exportScore = async (ti: number) => {
    const tr = mix?.tracks[ti];
    if (!tr?.midi) return;
    try {
      if (await saveScore(tr.midi, mix!.tempo ?? DEFAULT_TEMPO, tr.name, mix!.key ?? null)) setNote(t.score.exported);
    } catch (e) {
      setErr(errorText(e));
    }
  };
  const exportMidi = async (ti: number) => {
    const tr = mix?.tracks[ti];
    if (!tr?.midi) return;
    try {
      if (await saveMidi(tr.midi, mix!.tempo ?? DEFAULT_TEMPO, tr.name, mix!.chords ?? [])) setNote(t.midi.exported);
    } catch (e) {
      setErr(errorText(e));
    }
  };
  /** Every MIDI track in one multi-track `.mid` file (E7c). */
  const exportAllMidi = async () => {
    if (!mix) return;
    try {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const path = await save({ defaultPath: `${exportName || mix.name || "midi"}.mid`, filters: [{ name: "MIDI", extensions: ["mid"] }] }).catch(() => null);
      if (!path) return;
      await invoke("midi_export_mix", { mix, path });
      setExportNote(t.midi.exportedAll(mix.tracks.filter((x) => x.midi).length, path));
    } catch (e) {
      setErr(errorText(e));
    }
  };
  const setTempo = (patch: Partial<MixTempo> | null) =>
    change((m) => ({ ...m, tempo: patch === null ? null : { ...(m.tempo ?? { bpm: 120, beats_per_bar: 4, offset: 0 }), ...patch } }));
  const onLoaded = () => {
    const a = audio.current;
    const r = resume.current;
    resume.current = null;
    if (!a) return;
    a.currentTime = Math.min(at.current, a.duration || dur);
    setPos((at.current = a.currentTime));
    if (r?.play) a.play().catch(() => {});
  };

  // ---- clips ----
  const addClip = (ti: number, take: string, variant: number, start: number | null) => {
    if (!mix) return;
    if (mix.tracks[ti]?.midi) {
      setErr(t.midi.noAudioOnMidi);
      return;
    }
    const s = start ?? Math.max(0, ...mix.tracks[ti].clips.map((c, ci) => c.start + clipLen(ti, ci)));
    change((m) => {
      m.tracks[ti].clips.push({ take, variant, start: snap(s), offset: 0, length: null, gain_db: 0, fade_in: 0, fade_out: 0 });
      return m;
    });
    setSelClip({ track: ti, clip: mix.tracks[ti].clips.length });
    setSelTrack(ti);
  };
  // ---- recording (E6e) ----
  const recFrom = useRef(0);
  /** The audio track a recording goes to: the selected one, else a new track (null = full). */
  const recTarget = (m: Mix): number | null => (m.tracks[selTrack] && !m.tracks[selTrack].midi ? selTrack : m.tracks.length < MAX_TRACKS ? -1 : null);
  /** A track whose clips would overlap [a, b) (overlapping clips crossfade, which an overdub must not). */
  const busyAt = (ti: number, a: number, b: number) => mix!.tracks[ti].clips.some((c, ci) => c.start < b && a < c.start + clipLen(ti, ci));
  const onRecorded = (r: Recorded) => {
    if (!mix) return;
    const start = Math.round(r.start * 1000) / 1000;
    const end = start + r.seconds;
    let target = recTarget(mix);
    if (target !== null && target >= 0 && busyAt(target, start, end)) {
      // the selected track already plays there: the next free audio track, else a new one
      const free = mix.tracks.findIndex((tr, ti) => !tr.midi && !busyAt(ti, start, end));
      target = free >= 0 ? free : mix.tracks.length < MAX_TRACKS ? -1 : target;
    }
    if (target === null) return setErr(t.rec.noTrack);
    const ti = target < 0 ? mix.tracks.length : target;
    const name = target < 0 ? t.mix.defaultTrack(ti + 1) : mix.tracks[ti].name;
    change((m) => {
      if (target < 0) m.tracks.push(newTrack(ti + 1));
      // no snapping: the start is where the take was measured to belong
      m.tracks[ti].clips.push({ take: r.take_id, variant: r.variant, start, offset: 0, length: null, gain_db: 0, fade_in: 0, fade_out: 0 });
      return m;
    });
    setSelTrack(ti);
    setSelClip({ track: ti, clip: target < 0 ? 0 : mix.tracks[ti].clips.length });
    setPos((at.current = recFrom.current));
    setNote(t.rec.done(fmtTime(r.seconds), name));
    onTakesChanged?.();
  };
  const removeClip = (r: ClipRef) => {
    change((m) => {
      m.tracks[r.track].clips.splice(r.clip, 1);
      return m;
    });
    setSelClip(null);
  };
  /** Move a clip to the end of another track's list (or keep it on its own), optionally to a new start. */
  const moveClip = (r: ClipRef, to: number, start?: number) => {
    if (!mix) return;
    if (mix.tracks[to]?.midi) to = r.track;
    change((m) => {
      const [c] = m.tracks[r.track].clips.splice(r.clip, 1);
      if (start !== undefined) c.start = start;
      m.tracks[to].clips.push(c);
      return m;
    });
    const n = mix.tracks[to].clips.length;
    setSelClip({ track: to, clip: to === r.track ? n - 1 : n });
  };
  const setClip = (r: ClipRef, patch: Partial<MixClip>) =>
    change((m) => {
      Object.assign(m.tracks[r.track].clips[r.clip], patch);
      return m;
    });

  const laneAt = (x: number, y: number): { track: number; sec: number } | null => {
    const el = document.elementFromPoint(x, y)?.closest<HTMLElement>("[data-lane]");
    if (!el) return null;
    const r = el.getBoundingClientRect();
    return { track: Number(el.dataset.lane), sec: (x - r.left) / pps };
  };

  // Library drags follow the pointer over the whole window; the drop reads the latest state via a ref.
  const dropLib = useRef<(e: PointerEvent) => void>(() => {});
  dropLib.current = (e: PointerEvent) => {
    const d = drag;
    setDrag(null);
    if (d?.kind !== "lib" || !mix) return;
    const hit = laneAt(e.clientX, e.clientY);
    if (hit) addClip(hit.track, d.take, d.variant, snap(hit.sec));
    else if (!d.moved) addClip(Math.min(selTrack, mix.tracks.length - 1), d.take, d.variant, null);
  };
  const libDragging = drag?.kind === "lib";
  useEffect(() => {
    if (!libDragging) return;
    const move = (e: PointerEvent) =>
      setDrag((d) => (d?.kind === "lib" ? { ...d, x: e.clientX, y: e.clientY, moved: d.moved || Math.hypot(e.clientX - d.x, e.clientY - d.y) > 4 } : d));
    const up = (e: PointerEvent) => dropLib.current(e);
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
  }, [libDragging]);

  const onClipDown = (e: ReactPointerEvent<HTMLDivElement>, ref: ClipRef) => {
    if (e.button !== 0 || !mix) return;
    e.stopPropagation();
    e.currentTarget.setPointerCapture(e.pointerId);
    const start = mix.tracks[ref.track].clips[ref.clip].start;
    setSelClip(ref);
    setSelTrack(ref.track);
    setDrag({ kind: "clip", ref, x0: e.clientX, start0: start, start, over: ref.track, moved: false });
  };
  const onClipMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (drag?.kind !== "clip") return;
    if (!drag.moved && Math.abs(e.clientX - drag.x0) < 4) return;
    const hit = laneAt(e.clientX, e.clientY);
    setDrag({ ...drag, moved: true, start: snap(drag.start0 + (e.clientX - drag.x0) / pps), over: hit?.track ?? drag.over });
  };
  const onClipUp = () => {
    if (drag?.kind !== "clip") return;
    const d = drag;
    setDrag(null);
    if (!d.moved || !mix) return;
    moveClip(d.ref, d.over, d.start);
    setSelTrack(d.over);
  };

  // ---- keys ----
  const keys = useRef({ toggle, undo, redo, del: () => {} });
  keys.current = { toggle, undo, redo, del: () => selClip && removeClip(selClip) };
  useEffect(() => {
    const typing = (e: KeyboardEvent) => ["INPUT", "SELECT", "TEXTAREA"].includes((e.target as HTMLElement | null)?.tagName ?? "");
    const down = (e: KeyboardEvent) => {
      if (typing(e)) return;
      const k = keys.current;
      const mod = e.ctrlKey || e.metaKey;
      const key = e.key.toLowerCase();
      if (e.key === " ") {
        e.preventDefault();
        if (!e.repeat) k.toggle();
      } else if (e.key === "Delete" || e.key === "Backspace") k.del();
      else if (mod && key === "z") {
        e.preventDefault();
        if (e.shiftKey) k.redo();
        else k.undo();
      } else if (mod && key === "y") {
        e.preventDefault();
        k.redo();
      }
    };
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

  const doExport = async () => {
    if (!mix) return;
    setExporting(true);
    setExportNote("");
    try {
      const r = await invoke<MixExport>("mix_export", { mix, input: { name: exportName || null, stems } });
      setExportNote(t.mix.exported(r.dir, [...r.files, ...r.stems]) + `（${t.mix.readout(r.lufs, r.true_peak_db)}）`);
    } catch (e) {
      setExportNote(errorText(e));
    } finally {
      setExporting(false);
    }
  };

  // ---- view ----
  const sidebar = (
    <aside className="mix-lib" aria-label={t.mix.library}>
      <h4>{t.mix.library}</h4>
      <p className="muted small-text">{t.mix.libraryHint}</p>
      {takes.length === 0 && <p className="muted small-text">{t.mix.noTakes}</p>}
      <ul>
        {takes.map((tk) => (
          <li key={tk.id}>
            <span className="mix-lib-title" title={tk.title}>
              {tk.title}
            </span>
            <span className="chips">
              {tk.checks.map((c) => (
                <button
                  key={c.index}
                  className="chip grab"
                  disabled={!mix}
                  title={t.mix.clipTitle(tk.title, c.index)}
                  onPointerDown={(e) => {
                    if (e.button !== 0) return;
                    e.preventDefault();
                    setDrag({ kind: "lib", take: tk.id, variant: c.index, label: t.mix.clipTitle(tk.title, c.index), x: e.clientX, y: e.clientY, moved: false });
                  }}
                  onKeyDown={(e) => {
                    if ((e.key === "Enter" || e.key === " ") && mix) {
                      e.preventDefault();
                      e.stopPropagation();
                      addClip(Math.min(selTrack, mix.tracks.length - 1), tk.id, c.index, null);
                    }
                  }}
                >
                  v{c.index}
                </button>
              ))}
            </span>
          </li>
        ))}
      </ul>
    </aside>
  );

  const sc = selClip && mix?.tracks[selClip.track]?.clips[selClip.clip] ? selClip : null;
  const clip = sc ? mix!.tracks[sc.track].clips[sc.clip] : null;
  const cv = sc ? clipView(sc.track, sc.clip) : null;
  const v = view?.view;
  const master = mix?.master ?? null;
  // ruler ticks at least ~64 px apart
  const tick = [5, 10, 15, 30, 60, 120, 300].find((st) => st * pps >= 64) ?? 600;
  const ruler = Array.from({ length: Math.floor(span.current / tick) + 1 }, (_, i) => i * tick);
  // with a tempo the ruler counts bars (bar 1 starts at the offset), labels at least ~40 px apart
  const barLen = beatLen * (tempo?.beats_per_bar ?? 4);
  const barStep = tempo ? ([1, 2, 4, 8, 16, 32, 64].find((n) => n * barLen * pps >= 40) ?? 128) : 1;
  const bars = tempo
    ? Array.from({ length: Math.floor((span.current - tempo.offset) / (barLen * barStep)) + 1 }, (_, i) => ({ n: i * barStep + 1, s: tempo.offset + i * barStep * barLen }))
    : [];
  const gridStyle = (() => {
    if (!tempo || !showGrid) return undefined;
    const beatPx = beatLen * pps;
    const barPx = barLen * pps;
    const layers = ["linear-gradient(to right, var(--grid-bar) 1px, transparent 1px)"];
    const sizes = [`${barPx}px 100%`];
    const at = [`${(tempo.offset * pps) % barPx}px 0`];
    if (beatPx >= 8) {
      layers.push("linear-gradient(to right, var(--grid-beat) 1px, transparent 1px)");
      sizes.push(`${beatPx}px 100%`);
      at.push(`${(tempo.offset * pps) % beatPx}px 0`);
    }
    return { backgroundImage: layers.join(","), backgroundSize: sizes.join(","), backgroundPosition: at.join(","), backgroundRepeat: "repeat-x" };
  })();
  const loopShade = (cls: string) =>
    loopRange && <span className={cls} style={{ left: loopRange[0] * pps, width: Math.max(1, (loopRange[1] - loopRange[0]) * pps) }} />;
  const rulerSec = (e: ReactPointerEvent<HTMLDivElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    return Math.max(0, (e.clientX - r.left) / pps);
  };

  return (
    <section className="mixer">
      <div className="row mix-head">
        <label className="field">
          <span className="sr-only">{t.mix.pick}</span>
          <select value={mix?.id ?? ""} onChange={(e) => open(e.target.value)} disabled={!list?.length}>
            {!mix && <option value="">{t.mix.pick}</option>}
            {list?.map((m) => (
              <option key={m.id} value={m.id}>
                {m.id === mix?.id ? mix.name || m.id : m.name || m.id}
              </option>
            ))}
          </select>
        </label>
        {mix && (
          <label className="field grow">
            <span className="muted small-text">{t.mix.name}</span>
            <input value={mix.name} onChange={(e) => change((m) => ({ ...m, name: e.target.value }), "name")} />
          </label>
        )}
        <button onClick={create}>{t.mix.newMix}</button>
        {mix && <button onClick={duplicate}>{t.versions.duplicate}</button>}
        {mix && (
          <button className="link" onClick={remove}>
            {t.mix.deleteMix}
          </button>
        )}
      </div>

      <Explain text={t.uiMode.explain.mix} />
      {list && list.length === 0 && !mix && <p className="muted">{t.mix.empty}</p>}
      {mix && (
        <details className="tone-section mix-versions">
          <summary>
            <h4>{t.versions.title}</h4>
          </summary>
          <Versions
            reloadKey={mix.id}
            load={() => invoke<VersionInfo[]>("mix_versions", { id: mix.id })}
            save={(label, auto) => invoke("mix_save_version", { mix, label, auto })}
            restore={async (n) => {
              const m = await invoke<Mix>("mix_version", { id: mix.id, n });
              change(() => m);
              setSelClip(null);
            }}
            remove={(n) => invoke("mix_delete_version", { id: mix.id, n })}
            summary={(v) => t.versions.mixSummary(v.summary?.tracks ?? 0, v.summary?.clips ?? 0)}
          />
        </details>
      )}

      {mix && (
        <div className="mix-body">
          {sidebar}
          <div className="mix-main">
            <div className="row transport">
              <button className="primary play" onClick={toggle} disabled={!src}>
                {playing ? t.pause : t.play}
              </button>
              <span className="mono">
                {fmtTime(pos)} / {fmtTime(dur)}
              </span>
              <button onClick={undo} disabled={hist!.at === 0}>
                {t.undo}
              </button>
              <button onClick={redo} disabled={hist!.at >= hist!.stack.length - 1}>
                {t.redo}
              </button>
              {busy && <span className="muted small-text">{t.mix.rendering}</span>}
            </div>
            <div className="row tempo-row small-text">
              {tempo ? (
                <>
                  <span className="field">
                    <label htmlFor="mx-bpm">{t.mix.tempo.bpm}</label>
                    <Num id="mx-bpm" value={tempo.bpm} min={20} max={300} step={0.1} onCommit={(bpm) => setTempo({ bpm })} />
                    BPM
                  </span>
                  <span className="field">
                    <label htmlFor="mx-meter">{t.mix.tempo.meter}</label>
                    <select id="mx-meter" value={tempo.beats_per_bar} onChange={(e) => setTempo({ beats_per_bar: Number(e.target.value) })}>
                      {METERS.map((n) => (
                        <option key={n} value={n}>
                          {n}/4
                        </option>
                      ))}
                    </select>
                  </span>
                  <span className="field">
                    <label htmlFor="mx-off">{t.mix.tempo.offset}</label>
                    <Num id="mx-off" value={tempo.offset} min={0} step={0.01} onCommit={(offset) => setTempo({ offset })} />
                    {t.secUnit}
                  </span>
                  <label className="check">
                    <input type="checkbox" checked={showGrid} onChange={(e) => setShowGrid(e.target.checked)} />
                    {t.mix.tempo.grid}
                  </label>
                  <label className="check">
                    <input type="checkbox" checked={snapBeat} onChange={(e) => setSnapBeat(e.target.checked)} />
                    {t.mix.tempo.snap}
                  </label>
                  <label className="check" title={t.mix.tempo.clickHint}>
                    <input type="checkbox" checked={click} onChange={(e) => setClick(e.target.checked)} />
                    {t.mix.tempo.click}
                  </label>
                </>
              ) : (
                <button
                  onClick={() => {
                    const first = [...mix.tracks.flatMap((tr) => tr.clips)].sort((a, b) => a.start - b.start)[0];
                    setTempo({ bpm: (first && takeById.get(first.take)?.bpm) || 120, beats_per_bar: 4, offset: 0 });
                  }}
                >
                  {t.mix.tempo.set}
                </button>
              )}
              <button onClick={detectTempo} disabled={detecting || !hasClips(mix)} title={t.mix.tempo.detectHint}>
                {detecting ? t.mix.tempo.detecting : t.mix.tempo.detect}
              </button>
              {tempo && (
                <button className="link" onClick={() => setTempo(null)}>
                  {t.mix.tempo.remove}
                </button>
              )}
              {mix.loop ? (
                <span className="mono">
                  {t.mix.tempo.loop(fmtTime(mix.loop[0]), fmtTime(mix.loop[1]))}{" "}
                  <button className="link" onClick={() => change((m) => ({ ...m, loop: null }))}>
                    {t.mix.tempo.clearLoop}
                  </button>
                </span>
              ) : (
                <span className="muted">{t.mix.tempo.loopHint}</span>
              )}
            </div>
            <Explain text={t.uiMode.explain.record} />
            <Recorder
              preview={view && view.mix === mix && !busy ? view.view.preview : null}
              from={pos}
              bpm={tempo?.bpm ?? null}
              title={t.rec.takeTitle(mix.name)}
              target={(() => {
                const r = recTarget(mix);
                return r === null ? null : r < 0 ? t.rec.newTrack : mix.tracks[r].name;
              })()}
              onStart={() => {
                audio.current?.pause();
                recFrom.current = pos;
              }}
              onProgress={(s) => setPos((at.current = recFrom.current + s))}
              onDone={onRecorded}
            />
            {v && (
              <div className="chips small-text">
                {v.peak_db > 0 ? <span className="chip warn">{t.clipWarn(v.peak_db)}</span> : <span className="muted">{t.samplePeak(v.peak_db)}</span>}
                <span className="muted">{t.mix.readout(v.lufs, v.true_peak_db)}</span>
                {v.master && <span className="muted">{t.master.gain(v.master.gain_db)}</span>}
                {v.missing.length > 0 && <span className="chip warn">{t.mix.missing(v.missing.join("、"))}</span>}
              </div>
            )}
            {src && (
              <audio
                ref={audio}
                src={src}
                preload="auto"
                onLoadedMetadata={onLoaded}
                onPlay={() => setPlaying((playingNow.current = true))}
                onPause={() => setPlaying((playingNow.current = false))}
                onError={() => (resume.current = null)}
                onSeeked={() => audio.current && !resume.current && setPos((at.current = audio.current.currentTime))}
              />
            )}

            <Explain text={t.uiMode.explain.chords} />
            <div className="tracks" ref={lanes}>
              <div className="track ruler-row">
                <div className="track-head" />
                <div
                  className="lane ruler"
                  aria-label={t.mix.tempo.rulerLabel}
                  onPointerDown={(e) => {
                    if (e.button !== 0) return;
                    e.currentTarget.setPointerCapture(e.pointerId);
                    rulerDrag.current = { x0: e.clientX, s0: rulerSec(e), moved: false };
                  }}
                  onPointerMove={(e) => {
                    const d = rulerDrag.current;
                    if (!d || (!d.moved && Math.abs(e.clientX - d.x0) < 4)) return;
                    d.moved = true;
                    const [a, b] = [snap(d.s0), snap(rulerSec(e))];
                    setLoopDraft([Math.min(a, b), Math.max(a, b)]);
                  }}
                  onPointerUp={(e) => {
                    const d = rulerDrag.current;
                    rulerDrag.current = null;
                    if (!d) return;
                    if (!d.moved) seek(rulerSec(e));
                    else if (loopDraft && loopDraft[1] - loopDraft[0] >= 0.1) change((m) => ({ ...m, loop: loopDraft }));
                    setLoopDraft(null);
                  }}
                  onPointerCancel={() => {
                    rulerDrag.current = null;
                    setLoopDraft(null);
                  }}
                >
                  {loopShade("loop-region on-ruler")}
                  {tempo
                    ? bars.map((b) => (
                        <span key={b.n} className="tick bar-tick small-text mono" style={{ left: b.s * pps }}>
                          {t.mix.tempo.bar(b.n)}
                        </span>
                      ))
                    : ruler.map((s) => (
                        <span key={s} className="tick small-text mono" style={{ left: s * pps }}>
                          {fmtTime(s).replace(/\.0$/, "")}
                        </span>
                      ))}
                  {v && <span className="mix-end" style={{ left: v.duration * pps }} />}
                  <span className="playhead" style={{ left: pos * pps }} />
                </div>
              </div>
              <ChordTrack
                mix={mix}
                tempo={mix.tempo ?? DEFAULT_TEMPO}
                pps={pps}
                pos={pos}
                info={keyInfo}
                laneStyle={gridStyle}
                onChange={(fn) => change((m) => fn({ ...m, tempo: m.tempo ?? DEFAULT_TEMPO }))}
                onAddTrack={(part, name) => {
                  change((m) => ({ ...m, tempo: m.tempo ?? DEFAULT_TEMPO, tracks: [...m.tracks, newMidiTrack(m.tracks.length + 1, part, name)] }));
                  setSelTrack(mix.tracks.length);
                }}
              />
              {mix.tracks.map((tr, ti) => (
                <div key={ti} className={`track${selTrack === ti ? " sel" : ""}${tr.mute || (mix.tracks.some((x) => x.solo) && !tr.solo) ? " off" : ""}`}>
                  <div className="track-head" onClick={() => setSelTrack(ti)}>
                    <div className="row">
                      <input
                        className="track-name"
                        aria-label={t.mix.name}
                        value={tr.name}
                        onChange={(e) => track(ti, (x) => void (x.name = e.target.value), `name${ti}`)}
                      />
                      <button className={`ms${tr.mute ? " on" : ""}`} aria-pressed={tr.mute} title={t.mix.mute} onClick={() => track(ti, (x) => void (x.mute = !x.mute))}>
                        M
                      </button>
                      <button className={`ms${tr.solo ? " on" : ""}`} aria-pressed={tr.solo} title={t.mix.solo} onClick={() => track(ti, (x) => void (x.solo = !x.solo))}>
                        S
                      </button>
                      <button
                        className={`ms${isActive(tr.eq) ? " on" : ""}`}
                        title={isActive(tr.eq) ? `${t.tone.trackOn}：${eqSummary(tr.eq!)}` : t.tone.title}
                        onClick={(e) => {
                          e.stopPropagation();
                          setSelTrack(ti);
                          eqPanel.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
                        }}
                      >
                        EQ
                      </button>
                      <Pro>
                      <button
                        className={`ms${fxActive(tr.fx) ? " on" : ""}`}
                        title={fxActive(tr.fx) ? `${t.fx.trackOn}：${fxSummary(tr.fx!)}` : t.fx.title}
                        onClick={(e) => {
                          e.stopPropagation();
                          setSelTrack(ti);
                          eqPanel.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
                        }}
                      >
                        FX
                      </button>
                      <button
                        className={`ms${tr.plugins?.some((p) => !p.bypass) ? " on" : ""}`}
                        title={tr.plugins?.length ? `${t.plug.trackButton}：${tr.plugins.map((p) => p.name).join("、")}` : t.plug.title}
                        onClick={(e) => {
                          e.stopPropagation();
                          setSelTrack(ti);
                          eqPanel.current?.scrollIntoView({ behavior: "smooth", block: "nearest" });
                        }}
                      >
                        P
                      </button>
                      <button
                        className={`ms${autoTrack === ti || tr.automation?.length ? " on" : ""}`}
                        aria-pressed={autoTrack === ti}
                        title={tr.automation?.length ? `${t.automation.trackOn}（${t.automation.points(tr.automation.length)}）` : t.automation.title}
                        onClick={(e) => {
                          e.stopPropagation();
                          setSelTrack(ti);
                          setAutoTrack(autoTrack === ti ? null : ti);
                        }}
                      >
                        A
                      </button>
                      </Pro>
                    </div>
                    <Slider
                      label={t.mix.volume}
                      value={tr.gain_db}
                      min={TRACK_DB[0]}
                      max={TRACK_DB[1]}
                      step={0.5}
                      text={t.mix.db(tr.gain_db)}
                      onChange={(db) => track(ti, (x) => void (x.gain_db = db), `gain${ti}`)}
                      onReset={() => track(ti, (x) => void (x.gain_db = 0))}
                    />
                    <Slider
                      label={t.mix.pan}
                      value={tr.pan}
                      min={-1}
                      max={1}
                      step={0.05}
                      text={t.mix.panText(tr.pan)}
                      onChange={(p) => track(ti, (x) => void (x.pan = Math.round(p * 100) / 100), `pan${ti}`)}
                      onReset={() => track(ti, (x) => void (x.pan = 0))}
                    />
                    <button
                      className="link small-text"
                      disabled={mix.tracks.length <= 1}
                      onClick={() => {
                        if (tr.clips.length && !window.confirm(t.mix.removeTrackConfirm(tr.clips.length))) return;
                        change((m) => ({ ...m, tracks: m.tracks.filter((_, i) => i !== ti) }));
                        setSelClip(null);
                        setSelTrack(0);
                        setAutoTrack(null);
                      }}
                    >
                      {t.mix.removeTrack}
                    </button>
                  </div>
                  <div
                    className={`lane${drag && ((drag.kind === "lib" && drag.moved) || (drag.kind === "clip" && drag.moved)) ? " droppable" : ""}${drag?.kind === "clip" && drag.moved && drag.over === ti ? " over" : ""}`}
                    data-lane={ti}
                    style={gridStyle}
                    aria-label={t.mix.laneLabel(tr.name)}
                    onPointerDown={(e) => {
                      if (e.button !== 0) return;
                      setSelTrack(ti);
                      setSelClip(null);
                      const r = e.currentTarget.getBoundingClientRect();
                      seek((e.clientX - r.left) / pps);
                    }}
                  >
                    {loopShade("loop-region")}
                    {tr.midi && <MidiMini part={tr.midi} tempo={mix.tempo ?? DEFAULT_TEMPO} pps={pps} />}
                    {tr.clips.map((c, ci) => {
                      const moving = drag?.kind === "clip" && drag.moved && drag.ref.track === ti && drag.ref.clip === ci;
                      const start = moving ? drag.start : c.start;
                      const len = clipLen(ti, ci);
                      const cvw = clipView(ti, ci);
                      const tk = takeById.get(c.take);
                      const on = sc?.track === ti && sc.clip === ci;
                      return (
                        <div
                          key={ci}
                          className={`clip${on ? " on" : ""}${moving ? " moving" : ""}${cvw && !cvw.found ? " lost" : ""}`}
                          style={{ left: start * pps, width: Math.max(4, len * pps) }}
                          role="button"
                          tabIndex={0}
                          aria-pressed={on}
                          onPointerDown={(e) => onClipDown(e, { track: ti, clip: ci })}
                          onPointerMove={onClipMove}
                          onPointerUp={onClipUp}
                          onPointerCancel={() => setDrag(null)}
                          onFocus={() => setSelClip({ track: ti, clip: ci })}
                        >
                          <ClipWave view={cvw} />
                          <span className="clip-label small-text">{t.mix.clipTitle(tk?.title ?? c.take, c.variant)}</span>
                        </div>
                      );
                    })}
                    {((pro && autoTrack === ti) || !!tr.automation?.length) && (
                      <AutomationLane
                        points={tr.automation ?? []}
                        length={laneW / pps}
                        editable={pro && autoTrack === ti}
                        label={t.automation.laneOf(tr.name)}
                        onCommit={(points) => track(ti, (x) => void (x.automation = points.length ? points : undefined))}
                      />
                    )}
                    <span className="playhead" style={{ left: pos * pps }} />
                  </div>
                </div>
              ))}
            </div>
            <div className="row">
              <button disabled={mix.tracks.length >= MAX_TRACKS} onClick={() => change((m) => ({ ...m, tracks: [...m.tracks, newTrack(m.tracks.length + 1)] }))}>
                {pro ? t.mix.addTrack : t.uiMode.buttons.addAudioTrack}
              </button>
              <button
                disabled={mix.tracks.length >= MAX_TRACKS}
                onClick={() => {
                  change((m) => ({ ...m, tempo: m.tempo ?? DEFAULT_TEMPO, tracks: [...m.tracks, newMidiTrack(m.tracks.filter((x) => x.midi).length + 1)] }));
                  setSelTrack(mix.tracks.length);
                }}
              >
                {pro ? t.midi.addTrack : t.uiMode.buttons.addMidiTrack}
              </button>
              {note && <span className="muted small-text">{note}</span>}
              <span className="muted small-text">{t.mix.maxTracks(MAX_TRACKS)}</span>
            </div>
            {pro && autoTrack != null && mix.tracks[autoTrack] && (
              <p className="muted small-text">
                {t.automation.laneOf(mix.tracks[autoTrack].name)}：{t.automation.hint} {t.automation.trackHint}
              </p>
            )}

            <div className="mix-clip">
              <h4>{t.mix.clipPanel}</h4>
              <Explain text={t.uiMode.explain.clip} />
              {!clip || !sc ? (
                <p className="muted small-text">{t.mix.noClip}</p>
              ) : (
                <>
                  <p className="small-text">
                    {t.mix.clipTitle(takeById.get(clip.take)?.title ?? clip.take, clip.variant)}
                    {cv?.found && <span className="muted"> · {t.mix.sourceLen(fmtTime(cv.source_duration))}</span>}
                  </p>
                  <div className="row tools">
                    <span className="field">
                      <label htmlFor="mc-start">{t.mix.start}</label>
                      <Num id="mc-start" value={clip.start} min={0} step={0.1} onCommit={(s) => setClip(sc, { start: s })} />
                      {t.secUnit}
                    </span>
                    <span className="field">
                      <label htmlFor="mc-off">{t.mix.offset}</label>
                      <Num id="mc-off" value={clip.offset} min={0} max={cv?.source_duration} step={0.1} onCommit={(s) => setClip(sc, { offset: s })} />
                      {t.secUnit}
                    </span>
                    <span className="field">
                      <label htmlFor="mc-len">{t.mix.length}</label>
                      <Num id="mc-len" value={Math.round(clipLen(sc.track, sc.clip) * 100) / 100} min={0.1} step={0.1} onCommit={(s) => setClip(sc, { length: s })} />
                      {t.secUnit}
                      {clip.length != null && (
                        <button className="link small-text" onClick={() => setClip(sc, { length: null })}>
                          {t.mix.lengthFull}
                        </button>
                      )}
                    </span>
                  </div>
                  <div className="row tools">
                    <span className="field">
                      <label htmlFor="mc-gain">{t.mix.gain}</label>
                      <Num id="mc-gain" value={clip.gain_db} min={CLIP_DB[0]} max={CLIP_DB[1]} step={0.5} onCommit={(db) => setClip(sc, { gain_db: db })} />
                      {t.dbUnit}
                    </span>
                    <span className="field">
                      <label htmlFor="mc-fi">{t.mix.fadeIn}</label>
                      <Num id="mc-fi" value={clip.fade_in} min={0} step={0.5} onCommit={(s) => setClip(sc, { fade_in: s })} />
                      {t.secUnit}
                    </span>
                    <span className="field">
                      <label htmlFor="mc-fo">{t.mix.fadeOut}</label>
                      <Num id="mc-fo" value={clip.fade_out} min={0} step={0.5} onCommit={(s) => setClip(sc, { fade_out: s })} />
                      {t.secUnit}
                    </span>
                    {cv && (cv.fade_in > clip.fade_in + 0.005 || cv.fade_out > clip.fade_out + 0.005) && (
                      <span className="muted small-text">{t.mix.xfade(Math.max(cv.fade_in - clip.fade_in, cv.fade_out - clip.fade_out))}</span>
                    )}
                  </div>
                  <div className="row">
                    <span className="field">
                      <label htmlFor="mc-track">{t.mix.toTrack}</label>
                      <select
                        id="mc-track"
                        value={sc.track}
                        onChange={(e) => moveClip(sc, Number(e.target.value))}
                      >
                        {mix.tracks.map((tr, i) => (
                          <option key={i} value={i}>
                            {tr.name || t.mix.defaultTrack(i + 1)}
                          </option>
                        ))}
                      </select>
                    </span>
                    <button onClick={() => removeClip(sc)}>{t.mix.removeClip}</button>
                  </div>
                </>
              )}
            </div>

            {mix.tracks[selTrack] && (
              <div className="master" ref={eqPanel}>
                {mix.tracks[selTrack].midi && (
                  <>
                    <h4>{t.midi.title(mix.tracks[selTrack].name || t.midi.defaultTrack(selTrack + 1))}</h4>
                    <PianoRoll
                      key={`roll${selTrack}`}
                      part={mix.tracks[selTrack].midi!}
                      tempo={mix.tempo ?? DEFAULT_TEMPO}
                      pos={pos}
                      bank={bank}
                      songKey={mix.key ?? null}
                      scale={keyInfo?.scale ?? null}
                      onCommit={(p) => track(selTrack, (x) => void (x.midi = p))}
                      onImport={() => importMidi(selTrack)}
                      onExport={() => exportMidi(selTrack)}
                      onImportScore={() => importScore(selTrack)}
                      onExportScore={() => exportScore(selTrack)}
                    />
                    <Perform
                      mix={mix}
                      track={selTrack}
                      rev={performRev}
                      onQueued={(p) => change((m) => ({ ...m, pending: [...(m.pending ?? []), ...p] }))}
                    />
                  </>
                )}
                <Explain text={t.uiMode.explain.track} />
                <h4>{t.tone.trackTitle(mix.tracks[selTrack].name || t.mix.defaultTrack(selTrack + 1))}</h4>
                <ToneEditor
                  key={selTrack}
                  value={mix.tracks[selTrack].eq ?? null}
                  presets={tones}
                  disabled={false}
                  onCommit={(eq) => track(selTrack, (x) => void (x.eq = eq))}
                />
                <p className="muted small-text">{t.tone.trackHint}</p>
                {!pro && hiddenOn(mix.tracks[selTrack]) && <p className="muted small-text">{t.uiMode.hiddenActive(hiddenOn(mix.tracks[selTrack]))}</p>}
                <Pro>
                <h4>{t.fx.trackTitle(mix.tracks[selTrack].name || t.mix.defaultTrack(selTrack + 1))}</h4>
                <EffectsEditor
                  key={`fx${selTrack}`}
                  value={mix.tracks[selTrack].fx ?? null}
                  bpm={takeById.get(mix.tracks[selTrack].clips[0]?.take ?? "")?.bpm ?? null}
                  disabled={false}
                  idPrefix="mx-fx"
                  onCommit={(f) => track(selTrack, (x) => void (x.fx = f))}
                />
                <p className="muted small-text">{t.fx.trackHint}</p>
                <h4>{t.plug.trackTitle(mix.tracks[selTrack].name || t.mix.defaultTrack(selTrack + 1))}</h4>
                <PluginChain key={`plug-${mix.id}-${selTrack}`} value={mix.tracks[selTrack].plugins ?? []} onChange={(c) => track(selTrack, (x) => void (x.plugins = c))} />
                <p className="muted small-text">{t.plug.trackHint}</p>
                </Pro>
              </div>
            )}

            <div className="master">
              <AddTrack
                mix={mix}
                selTrack={selTrack}
                duration={v?.duration ?? 0}
                rev={performRev}
                onQueued={(p) => change((m) => ({ ...m, pending: [...(m.pending ?? []), p] }))}
              />
            </div>

            <div className="master">
              <Accomp
                mix={mix}
                selTrack={selTrack}
                duration={v?.duration ?? 0}
                rev={performRev}
                onQueued={(p) => change((m) => ({ ...m, pending: [...(m.pending ?? []), p] }))}
              />
            </div>

            {hasClips(mix) && <MixHints mix={mix} tones={tones} onApply={applyHint} />}

            <div className="master">
              <h4>{t.mix.masterTitle}</h4>
              <Explain text={t.uiMode.explain.master} />
              <div className="chips" role="group" aria-label={t.mix.masterTitle}>
                <button className={`chip${!master ? " on" : ""}`} aria-pressed={!master} onClick={() => change((m) => ({ ...m, master: null }))}>
                  {t.master.off}
                </button>
                {presets.map((p) => (
                  <button
                    key={p.id}
                    className={`chip${master?.loudness === p.id ? " on" : ""}`}
                    aria-pressed={master?.loudness === p.id}
                    onClick={() => change((m) => ({ ...m, master: { loudness: p.id, style: m.master?.style ?? "natural" } }))}
                  >
                    {t.master.preset(p.label ?? p.id, p.lufs)}
                  </button>
                ))}
              </div>
              <Pro>
              <details>
                <summary>{t.master.advanced}</summary>
                <label className="check">
                  <input
                    type="checkbox"
                    checked={master?.style === "punch"}
                    disabled={!master}
                    onChange={(e) => change((m) => ({ ...m, master: m.master && { ...m.master, style: e.target.checked ? "punch" : "natural" } }))}
                  />
                  {t.master.punch}
                </label>
                <p className="muted small-text">{t.master.natural}</p>
              </details>
              </Pro>
              {v?.master?.style === "punch" && <p className="muted small-text">{t.master.dynamics(v.master.compression_db, v.master.limiting_db)}</p>}
            </div>

            <div className="master">
              <h4>{t.mix.exportTitle}</h4>
              <Explain text={t.uiMode.explain.export} />
              <div className="row">
                <label className="field grow">
                  <span className="muted small-text">{t.mix.exportName}</span>
                  <input value={exportName} placeholder={mix.name} onChange={(e) => setExportName(e.target.value)} />
                </label>
                <button className="primary" disabled={exporting || !hasClips(mix)} onClick={doExport}>
                  {exporting ? t.mix.exporting : pro ? t.mix.exportBtn : t.uiMode.buttons.export}
                </button>
              </div>
              <label className="check small-text">
                <input type="checkbox" checked={stems} onChange={(e) => setStems(e.target.checked)} />
                {t.mix.stems}
              </label>
              {mix.tracks.some((x) => x.midi) && (
                <button onClick={exportAllMidi}>
                  {t.midi.exportAll}
                </button>
              )}
              {exportNote && <p className="small-text note">{exportNote}</p>}
            </div>

            {err && <p className="error small-text">{err}</p>}
            <p className="muted small-text hint">{t.mix.hint}</p>
          </div>
        </div>
      )}

      {drag?.kind === "lib" && drag.moved && (
        <div className="drag-ghost small-text" style={{ left: drag.x + 12, top: drag.y + 8 }}>
          {drag.label}
        </div>
      )}
    </section>
  );
}
