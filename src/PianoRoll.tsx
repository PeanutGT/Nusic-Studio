/**
 * Piano roll for a MIDI track (milestone E6d): draw, move, resize and delete notes on the beat grid.
 * G5 adds a read-only staff above it (same horizontal scale, scrolls with it) and step input:
 * notes typed at a cursor with letter and duration keys, each one an ordinary undoable change.
 */
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { GM_PROGRAMS, isBlack, keyName } from "./gm";
import { t } from "./i18n";
import Staff from "./Staff";
import { errorText, type ChordMark, type MidiNote, type MidiPart, type MixTempo, type ScoreImport, type SoundFontStatus, type StaffLayout, type StepKey, type StepState } from "./types";

const LOW = 24; // C1
const HIGH = 108; // C8
const ROW = 12;
const KEYS = Array.from({ length: HIGH - LOW + 1 }, (_, i) => HIGH - i);
const GRIDS = [1, 0.5, 0.25, 1 / 3];
const ZOOMS = [16, 24, 40, 64, 96];
const EDGE = 6; // px from a note's right end that resizes it
/** Step input durations (keys 1–5), beats. */
const STEP_LENGTHS = [4, 2, 1, 0.5, 0.25];
/** MIDI keyboard notes this close together (ms) go into one chord. */
const MIDI_CHORD_MS = 40;

type Drag = { kind: "move" | "resize" | "new"; i: number; x0: number; y0: number; orig: MidiNote; moved: boolean };

const sortNotes = (ns: MidiNote[]) => [...ns].sort((a, b) => a.start - b.start || a.pitch - b.pitch);
const round = (x: number) => Math.round(x * 1000) / 1000;

/** SoundFont banks and the default bank's download, polled while it runs. */
export function useSoundFonts(onReady: () => void) {
  const [st, setSt] = useState<SoundFontStatus | null>(null);
  const wasDownloading = useRef(false);
  useEffect(() => {
    let timer = 0;
    let alive = true;
    const poll = async () => {
      const s = await invoke<SoundFontStatus>("soundfont_status").catch(() => null);
      if (!alive) return;
      setSt(s);
      if (wasDownloading.current && s && !s.downloading) onReady();
      wasDownloading.current = !!s?.downloading;
      if (s?.downloading) timer = window.setTimeout(poll, 500);
    };
    poll();
    return () => {
      alive = false;
      window.clearTimeout(timer);
    };
  }, [st?.downloading ? 1 : 0]); // eslint-disable-line react-hooks/exhaustive-deps
  const install = async () => {
    await invoke("soundfont_install");
    setSt((s) => (s ? { ...s, downloading: [0, null], error: null } : s));
  };
  return { st, install };
}

export default function PianoRoll({
  part,
  tempo,
  pos,
  bank,
  onCommit,
  onImport,
  onExport,
  onImportScore,
  onExportScore,
  songKey = null,
  scale = null,
}: {
  part: MidiPart;
  tempo: MixTempo;
  /** Playhead, seconds on the mix timeline. */
  pos: number;
  bank: ReturnType<typeof useSoundFonts>;
  onCommit: (p: MidiPart) => void;
  onImport: () => void;
  onExport: () => void;
  /** G5: import a MusicXML score; export this track as MusicXML. */
  onImportScore: () => void;
  onExportScore: () => void;
  /** The mix key (H2) and its scale's pitch classes, for marking and keeping to in-key notes. */
  songKey?: string | null;
  scale?: number[] | null;
}) {
  const [notes, setNotes] = useState<MidiNote[]>(part.notes);
  useEffect(() => setNotes(part.notes), [part.notes]);
  const [sel, setSel] = useState<number | null>(null);
  const [grid, setGrid] = useState(0.5);
  const [ppb, setPpb] = useState(40);
  const [vel, setVel] = useState(100);
  const [showKey, setShowKey] = useState(true);
  const [keyOnly, setKeyOnly] = useState(false);
  const inKey = (p: number) => !!scale && scale.includes(((p % 12) + 12) % 12);
  /** With "only in-key notes", the nearest in-key key (upward first on a tie). */
  const fit = (p: number) => {
    if (!keyOnly || !scale?.length) return p;
    for (const d of [0, 1, -1, 2, -2]) {
      const q = p + d;
      if (q >= LOW && q <= HIGH && inKey(q)) return q;
    }
    return p;
  };
  const drag = useRef<Drag | null>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const staffView = useRef<HTMLDivElement>(null);
  const area = useRef<HTMLDivElement>(null);
  const beatSec = 60 / tempo.bpm;
  const bar = tempo.beats_per_bar;

  const endBeat = notes.reduce((m, n) => Math.max(m, n.start + n.length), 0);
  const playBeat = (pos - tempo.offset) / beatSec;
  const beats = Math.ceil(Math.max(32, endBeat + 8, playBeat + 4) / bar) * bar;

  // ---- G5 staff view ----
  const [showStaff, setShowStaff] = useState(true);
  const [layout, setLayout] = useState<StaffLayout | null>(null);
  useEffect(() => {
    if (!showStaff) return;
    let live = true;
    invoke<StaffLayout>("score_layout", { part: { ...part, notes }, beatsPerBar: bar, key: songKey }).then(
      (l) => live && setLayout(l),
      () => live && setLayout(null),
    );
    return () => {
      live = false;
    };
  }, [part.notes, part.drums, bar, songKey, showStaff]); // eslint-disable-line react-hooks/exhaustive-deps

  // ---- G5 step input ----
  const [stepOn, setStepOn] = useState(false);
  const [step, setStep] = useState<StepState>({ cursor: 0, last: null });
  const [dur, setDur] = useState(2);
  const [dotted, setDotted] = useState(false);
  const [triplet, setTriplet] = useState(false);
  const [stepErr, setStepErr] = useState("");
  const [midiIn, setMidiIn] = useState<string>("");
  const stepLen = STEP_LENGTHS[dur] * (dotted ? 1.5 : 1) * (triplet ? 2 / 3 : 1);
  const live = useRef({ part, step });
  useEffect(() => {
    live.current.part = part;
  }, [part]);
  const chain = useRef<Promise<void>>(Promise.resolve());
  /** Queue one key press: presses run one after another on the latest part and cursor. */
  const press = (k: StepKey) => {
    const length = stepLen;
    chain.current = chain.current.then(async () => {
      const cur = live.current;
      const last = cur.step.last;
      const st = last && !cur.part.notes.some((n) => n.pitch === last.pitch && n.start === last.start && n.length === last.length) ? { ...cur.step, last: null } : cur.step;
      try {
        const out = await invoke<{ part: MidiPart; state: StepState }>("score_step", { part: cur.part, state: st, step: k, length, key: songKey, velocity: vel });
        const changed = JSON.stringify(out.part.notes) !== JSON.stringify(cur.part.notes);
        live.current = { part: changed ? out.part : cur.part, step: out.state };
        setStep(out.state);
        setStepErr("");
        if (changed) onCommit(out.part);
      } catch (e) {
        setStepErr(errorText(e));
      }
    });
  };
  const moveCursor = (beat: number) => {
    const s = { cursor: Math.max(0, round(beat)), last: null };
    live.current.step = s;
    setStep(s);
  };
  const startStep = () => {
    moveCursor(Math.ceil(endBeat / grid - 1e-6) * grid);
    setStepOn(true);
    setStepErr("");
  };
  const pressRef = useRef(press);
  pressRef.current = press;
  const keyRef = useRef<(e: KeyboardEvent) => void>(() => {});
  keyRef.current = (e: KeyboardEvent) => {
    if (e.ctrlKey || e.metaKey || e.altKey) return;
    const k = e.key;
    const lower = k.toLowerCase();
    const p = pressRef.current;
    let done = true;
    if (/^[a-g]$/.test(lower)) p({ type: "letter", letter: lower.toUpperCase(), chord: e.shiftKey });
    else if (k >= "1" && k <= "5") setDur(Number(k) - 1);
    else if (k === ".") setDotted((d) => !d);
    else if (lower === "t") setTriplet((x) => !x);
    else if (k === "0" || lower === "r") p({ type: "rest" });
    else if (k === "Backspace") p({ type: "back" });
    else if (k === "#" || k === "+" || k === "=") p({ type: "shift", semitones: 1 });
    else if (k === "-" || k === "_") p({ type: "shift", semitones: -1 });
    else if (k === "ArrowUp") p({ type: "shift", semitones: 12 });
    else if (k === "ArrowDown") p({ type: "shift", semitones: -12 });
    else if (k === "ArrowRight") moveCursor(live.current.step.cursor + stepLen);
    else if (k === "ArrowLeft") moveCursor(live.current.step.cursor - stepLen);
    else if (k === "Escape") setStepOn(false);
    else done = false;
    if (done) {
      e.preventDefault();
      e.stopPropagation();
    }
  };
  useEffect(() => {
    if (!stepOn) return;
    const typing = (e: KeyboardEvent) => ["INPUT", "SELECT", "TEXTAREA"].includes((e.target as HTMLElement | null)?.tagName ?? "");
    // capture phase: runs before the mixer's own keys (Backspace deletes a clip there)
    const down = (e: KeyboardEvent) => !typing(e) && keyRef.current(e);
    window.addEventListener("keydown", down, true);
    return () => window.removeEventListener("keydown", down, true);
  }, [stepOn]);
  // keep the cursor in view
  useEffect(() => {
    const el = scroller.current;
    if (!stepOn || !el) return;
    const x = step.cursor * ppb;
    const view = el.clientWidth - 64;
    if (x < el.scrollLeft || x > el.scrollLeft + view - 40) el.scrollLeft = Math.max(0, x - view / 3);
  }, [step.cursor, stepOn, ppb]);
  // Web MIDI keyboard (optional): note-ons enter pitches, near-simultaneous ones make a chord
  const midiAccess = useRef<MIDIAccess | null>(null);
  const connectMidi = async () => {
    if (!navigator.requestMIDIAccess) {
      setMidiIn(t.score.midiUnsupported);
      return;
    }
    try {
      const access = await navigator.requestMIDIAccess();
      midiAccess.current = access;
      let lastOn = -1e9;
      const listen = () => {
        let n = 0;
        access.inputs.forEach((input) => {
          n++;
          input.onmidimessage = (m) => {
            const d = m.data;
            if (!d || d.length < 3 || (d[0] & 0xf0) !== 0x90 || d[2] === 0) return;
            const now = performance.now();
            const chord = now - lastOn < MIDI_CHORD_MS;
            lastOn = now;
            pressRef.current({ type: "pitch", pitch: d[1], chord });
          };
        });
        setMidiIn(n ? t.score.midiOn(n) : t.score.midiNone);
      };
      listen();
      access.onstatechange = listen;
    } catch (e) {
      setMidiIn(errorText(e));
    }
  };
  useEffect(() => {
    if (stepOn) return;
    const a = midiAccess.current;
    if (a) {
      a.inputs.forEach((input) => (input.onmidimessage = null));
      a.onstatechange = null;
      midiAccess.current = null;
      setMidiIn("");
    }
  }, [stepOn]);
  const barBeat = (b: number) => [Math.floor(b / bar + 1e-9) + 1, b - Math.floor(b / bar + 1e-9) * bar + 1] as const;

  // start scrolled to the notes (or middle C)
  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const mid = notes.length ? notes.reduce((s, n) => s + n.pitch, 0) / notes.length : 60;
    el.scrollTop = (HIGH - mid) * ROW - el.clientHeight / 2;
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  const snap = (b: number) => Math.max(0, Math.floor(b / grid + 1e-6) * grid);
  const at = (e: ReactPointerEvent) => {
    const r = area.current!.getBoundingClientRect();
    return { beat: (e.clientX - r.left) / ppb, pitch: Math.max(LOW, Math.min(HIGH, HIGH - Math.floor((e.clientY - r.top) / ROW))) };
  };
  const commit = (ns: MidiNote[]) => onCommit({ ...part, notes: sortNotes(ns) });

  const onDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    if (e.button !== 0) return;
    e.currentTarget.setPointerCapture(e.pointerId);
    const hit = (e.target as HTMLElement).closest<HTMLElement>("[data-note]");
    if (hit) {
      const i = Number(hit.dataset.note);
      const r = hit.getBoundingClientRect();
      setSel(i);
      drag.current = { kind: r.right - e.clientX <= EDGE ? "resize" : "move", i, x0: e.clientX, y0: e.clientY, orig: notes[i], moved: false };
      return;
    }
    const p = at(e);
    const n: MidiNote = { pitch: fit(p.pitch), start: round(snap(p.beat)), length: round(grid), velocity: vel };
    setNotes([...notes, n]);
    setSel(notes.length);
    drag.current = { kind: "new", i: notes.length, x0: e.clientX, y0: e.clientY, orig: n, moved: true };
  };
  const onMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = drag.current;
    if (!d) return;
    if (!d.moved && Math.abs(e.clientX - d.x0) < 3 && Math.abs(e.clientY - d.y0) < 3) return;
    d.moved = true;
    const db = (e.clientX - d.x0) / ppb;
    const o = d.orig;
    let n: MidiNote;
    if (d.kind === "move") {
      const dp = -Math.round((e.clientY - d.y0) / ROW);
      n = { ...o, start: round(Math.max(0, Math.round((o.start + db) / grid) * grid)), pitch: fit(Math.max(LOW, Math.min(HIGH, o.pitch + dp))) };
    } else {
      n = { ...o, length: round(Math.max(grid, Math.round((o.length + db) / grid) * grid)) };
    }
    setNotes((ns) => ns.map((x, k) => (k === d.i ? n : x)));
  };
  const onUp = () => {
    const d = drag.current;
    drag.current = null;
    if (d?.moved) commit(notes);
  };
  const remove = (i: number) => {
    setSel(null);
    commit(notes.filter((_, k) => k !== i));
  };
  const setNote = (i: number, patch: Partial<MidiNote>) => commit(notes.map((x, k) => (k === i ? { ...x, ...patch } : x)));

  const s = bank.st;
  const bankName = part.soundfont ?? s?.banks[0]?.file;
  const needsDefault = !part.soundfont && s && !s.default_installed;
  const cur = sel != null ? notes[sel] : null;

  return (
    <div className="roll">
      {needsDefault && (
        <div className="roll-bank small-text">
          {s.downloading ? (
            <span>{t.midi.downloading(s.downloading[0] / 1e6, s.downloading[1] ? s.downloading[1] / 1e6 : null)}</span>
          ) : (
            <>
              <span>{t.midi.needBank}</span>
              <button className="primary" onClick={bank.install}>
                {t.midi.install}
              </button>
            </>
          )}
          {s.error && <span className="error">{s.error}</span>}
        </div>
      )}
      <div className="row tools small-text roll-tools">
        <span className="field">
          <label htmlFor="roll-prog">{t.midi.instrument}</label>
          <select id="roll-prog" value={part.drums ? -1 : part.program} onChange={(e) => {
            const v = Number(e.target.value);
            onCommit(v < 0 ? { ...part, drums: true } : { ...part, drums: false, program: v });
          }}>
            <option value={-1}>{t.midi.drumKit}</option>
            {t.midi.families.map((fam, f) => (
              <optgroup key={f} label={fam}>
                {GM_PROGRAMS.slice(f * 8, f * 8 + 8).map((name, k) => (
                  <option key={k} value={f * 8 + k}>
                    {f * 8 + k + 1}. {name}
                  </option>
                ))}
              </optgroup>
            ))}
          </select>
        </span>
        {s && s.banks.length > 1 && (
          <span className="field">
            <label htmlFor="roll-bank">{t.midi.bank}</label>
            <select id="roll-bank" value={bankName} onChange={(e) => onCommit({ ...part, soundfont: e.target.value === s.banks[0].file && s.default_installed ? null : e.target.value })}>
              {s.banks.map((b) => (
                <option key={b.file} value={b.file}>
                  {b.file}（{b.mb} MB）
                </option>
              ))}
            </select>
          </span>
        )}
        <span className="field">
          <label htmlFor="roll-grid">{t.midi.grid}</label>
          <select id="roll-grid" value={grid} onChange={(e) => setGrid(Number(e.target.value))}>
            {GRIDS.map((g) => (
              <option key={g} value={g}>
                {t.midi.gridName(g)}
              </option>
            ))}
          </select>
        </span>
        <span className="field">
          <label htmlFor="roll-zoom">{t.midi.zoom}</label>
          <select id="roll-zoom" value={ppb} onChange={(e) => setPpb(Number(e.target.value))}>
            {ZOOMS.map((z) => (
              <option key={z} value={z}>
                {z} px／{t.midi.beat}
              </option>
            ))}
          </select>
        </span>
        <span className="field">
          <label htmlFor="roll-vel">{cur ? t.midi.noteVelocity : t.midi.newVelocity}</label>
          <input
            id="roll-vel"
            type="range"
            min={1}
            max={127}
            value={cur ? cur.velocity : vel}
            onChange={(e) => (cur && sel != null ? setNotes(notes.map((x, k) => (k === sel ? { ...x, velocity: Number(e.target.value) } : x))) : setVel(Number(e.target.value)))}
            onPointerUp={() => cur && sel != null && setNote(sel, { velocity: notes[sel].velocity })}
          />
          <span className="mono">{cur ? cur.velocity : vel}</span>
        </span>
        <button onClick={onImport}>{t.midi.import}</button>
        <button onClick={onExport} disabled={!notes.length}>
          {t.midi.export}
        </button>
        <button onClick={onImportScore}>{t.score.import}</button>
        <button onClick={onExportScore} disabled={!notes.length || part.drums} title={t.score.exportHint}>
          {t.score.export}
        </button>
        <span className="muted">{t.midi.count(notes.length)}</span>
        {scale && songKey ? (
          <>
            <label className="check" title={t.midi.inKeyHint(songKey)}>
              <input type="checkbox" checked={showKey} onChange={(e) => setShowKey(e.target.checked)} />
              {t.midi.inKey}（{songKey}）
            </label>
            <label className="check" title={t.midi.inKeyHint(songKey)}>
              <input type="checkbox" checked={keyOnly} onChange={(e) => setKeyOnly(e.target.checked)} />
              {t.midi.inKeyOnly}
            </label>
          </>
        ) : (
          <span className="muted">{t.midi.noKey}</span>
        )}
      </div>
      {cur && (
        <div className="small-text mono muted">
          {t.midi.noteInfo(keyName(cur.pitch), cur.start + 1, cur.length)}
        </div>
      )}
      <div className="row tools small-text roll-tools">
        <label className="check">
          <input type="checkbox" checked={showStaff} onChange={(e) => setShowStaff(e.target.checked)} />
          {t.score.showStaff}
        </label>
        {showStaff && layout && !layout.drums && (
          <span className="muted">{layout.key ? (layout.detected ? t.score.keyDetected(layout.key) : t.score.keyFromMix(layout.key)) : t.score.noKeyYet}</span>
        )}
        <button className={stepOn ? "primary" : ""} onClick={() => (stepOn ? setStepOn(false) : startStep())} aria-pressed={stepOn}>
          {stepOn ? t.score.stepOn : t.score.step}
        </button>
      </div>
      {stepOn && (
        <div className="step-panel small-text">
          <div className="row tools roll-tools">
            <span className="mono">{t.score.cursor(...barBeat(step.cursor))}</span>
            {t.score.durations.map((name, i) => (
              <button key={i} className={dur === i ? "primary" : ""} onClick={() => setDur(i)} title={`${i + 1}`}>
                {i + 1} {name}
              </button>
            ))}
            <button className={dotted ? "primary" : ""} onClick={() => setDotted(!dotted)} title=".">
              . {t.score.dotted}
            </button>
            <button className={triplet ? "primary" : ""} onClick={() => setTriplet(!triplet)} title="T">
              T {t.score.triplet}
            </button>
            <span className="muted">{t.score.length(stepLen)}</span>
          </div>
          <div className="row tools roll-tools">
            {["C", "D", "E", "F", "G", "A", "B"].map((l) => (
              <button key={l} className="step-key" onClick={(e) => press({ type: "letter", letter: l, chord: e.shiftKey })}>
                {l}
              </button>
            ))}
            <button onClick={() => press({ type: "shift", semitones: 1 })} title="# / +">
              ♯ {t.score.sharp}
            </button>
            <button onClick={() => press({ type: "shift", semitones: -1 })} title="-">
              ♭ {t.score.flat}
            </button>
            <button onClick={() => press({ type: "shift", semitones: 12 })} title="↑">
              {t.score.octUp}
            </button>
            <button onClick={() => press({ type: "shift", semitones: -12 })} title="↓">
              {t.score.octDown}
            </button>
            <button onClick={() => press({ type: "rest" })} title="0 / R">
              {t.score.rest}
            </button>
            <button onClick={() => press({ type: "back" })} title="Backspace">
              ⌫ {t.score.back}
            </button>
            <button onClick={connectMidi}>{t.score.midiConnect}</button>
            {midiIn && <span className="muted">{midiIn}</span>}
          </div>
          {stepErr && <div className="error">{stepErr}</div>}
          <p className="muted">{t.score.keysHelp}</p>
        </div>
      )}
      {showStaff &&
        (layout?.drums ? (
          <p className="muted small-text">{t.score.drums}</p>
        ) : (
          <Staff
            ref={staffView}
            layout={layout}
            ppb={ppb}
            beats={beats}
            bar={bar}
            playBeat={playBeat}
            cursor={stepOn ? step.cursor : null}
            onPick={stepOn ? (b) => moveCursor(Math.floor(b / grid + 1e-6) * grid) : undefined}
          />
        ))}
      <div
        className="roll-view"
        ref={scroller}
        onScroll={(e) => {
          if (staffView.current) staffView.current.scrollLeft = e.currentTarget.scrollLeft;
        }}
      >
        <div className="roll-keys" style={{ height: KEYS.length * ROW }}>
          {KEYS.map((k) => (
            <div key={k} className={`roll-key${isBlack(k) ? " black" : ""}${showKey && inKey(k) ? " inkey" : ""}`} style={{ height: ROW }}>
              {k % 12 === 0 ? keyName(k) : ""}
            </div>
          ))}
        </div>
        <div
          ref={area}
          className="roll-area"
          role="application"
          tabIndex={0}
          aria-label={t.midi.areaLabel}
          style={{
            width: beats * ppb,
            height: KEYS.length * ROW,
            backgroundSize: `${ppb * bar}px 100%, ${ppb}px 100%${grid < 1 && ppb * grid >= 6 ? `, ${ppb * grid}px 100%` : ""}`,
            backgroundImage: `linear-gradient(to right, var(--grid-bar) 1px, transparent 1px), linear-gradient(to right, var(--grid-beat) 1px, transparent 1px)${grid < 1 && ppb * grid >= 6 ? ", linear-gradient(to right, var(--grid-sub) 1px, transparent 1px)" : ""}`,
          }}
          onPointerDown={onDown}
          onPointerMove={(e) => {
            onMove(e);
            const hit = (e.target as HTMLElement).closest<HTMLElement>("[data-note]");
            e.currentTarget.style.cursor = hit && hit.getBoundingClientRect().right - e.clientX <= EDGE ? "ew-resize" : hit ? "grab" : "crosshair";
          }}
          onPointerUp={onUp}
          onPointerCancel={() => {
            drag.current = null;
            setNotes(part.notes);
          }}
          onKeyDown={(e) => {
            if ((e.key === "Delete" || e.key === "Backspace") && sel != null && notes[sel]) {
              e.preventDefault();
              e.stopPropagation();
              remove(sel);
            }
          }}
        >
          {KEYS.map((k, r) => (isBlack(k) ? <div key={k} className="roll-row black" style={{ top: r * ROW, height: ROW }} /> : null))}
          {showKey && scale && KEYS.map((k, r) => (inKey(k) ? <div key={`k${k}`} className="roll-row inkey" style={{ top: r * ROW, height: ROW }} /> : null))}
          {notes.map((n, i) => (
            <div
              key={i}
              data-note={i}
              className={`roll-note${sel === i ? " on" : ""}`}
              title={t.midi.noteInfo(keyName(n.pitch), n.start + 1, n.length)}
              style={{ left: n.start * ppb, top: (HIGH - n.pitch) * ROW, width: Math.max(3, n.length * ppb - 1), height: ROW - 1, opacity: 0.45 + (0.55 * n.velocity) / 127 }}
              onDoubleClick={(e) => {
                e.stopPropagation();
                remove(i);
              }}
              onContextMenu={(e) => {
                e.preventDefault();
                remove(i);
              }}
            />
          ))}
          {playBeat >= 0 && <span className="roll-playhead" style={{ left: playBeat * ppb }} />}
          {stepOn && <span className="roll-cursor" style={{ left: step.cursor * ppb }} />}
        </div>
      </div>
      <p className="muted small-text">{t.midi.hint}</p>
      {showStaff && !layout?.drums && <p className="muted small-text">{t.score.staffHint}</p>}
    </div>
  );
}

/** Open a `.mid` file and read its parts. */
export async function pickMidi(): Promise<{ bpm: number | null; parts: [string, MidiPart][]; chords: ChordMark[] } | null> {
  const { open } = await import("@tauri-apps/plugin-dialog");
  const path = await open({ filters: [{ name: "MIDI", extensions: ["mid", "midi"] }] }).catch(() => null);
  if (!path || Array.isArray(path)) return null;
  return invoke("midi_import", { path });
}

/** Save one part as a `.mid` file, with the chord track as markers (H2). */
export async function saveMidi(part: MidiPart, tempo: MixTempo, name: string, chords: ChordMark[] = []): Promise<boolean> {
  const { save } = await import("@tauri-apps/plugin-dialog");
  const path = await save({ defaultPath: `${name || "midi"}.mid`, filters: [{ name: "MIDI", extensions: ["mid"] }] }).catch(() => null);
  if (!path) return false;
  await invoke("midi_export", { part, tempo, chords, path });
  return true;
}

/** Open a MusicXML score (.musicxml, .xml, .mxl) and read its parts (G5). */
export async function pickScore(): Promise<ScoreImport | null> {
  const { open } = await import("@tauri-apps/plugin-dialog");
  const path = await open({ filters: [{ name: "MusicXML", extensions: ["musicxml", "xml", "mxl"] }] }).catch(() => null);
  if (!path || Array.isArray(path)) return null;
  return invoke("score_import", { path });
}

/** Save one part as a MusicXML score for a notation program (G5). */
export async function saveScore(part: MidiPart, tempo: MixTempo, name: string, key: string | null): Promise<boolean> {
  const { save } = await import("@tauri-apps/plugin-dialog");
  const path = await save({ defaultPath: `${name || "score"}.musicxml`, filters: [{ name: "MusicXML", extensions: ["musicxml"] }] }).catch(() => null);
  if (!path) return false;
  await invoke("score_export", { name: name || "Score", part, tempo, key, path });
  return true;
}
