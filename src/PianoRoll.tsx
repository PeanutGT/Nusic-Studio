/** Piano roll for a MIDI track (milestone E6d): draw, move, resize and delete notes on the beat grid. */
import { invoke } from "@tauri-apps/api/core";
import { useEffect, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import { GM_PROGRAMS, isBlack, keyName } from "./gm";
import { t } from "./i18n";
import type { ChordMark, MidiNote, MidiPart, MixTempo, SoundFontStatus } from "./types";

const LOW = 24; // C1
const HIGH = 108; // C8
const ROW = 12;
const KEYS = Array.from({ length: HIGH - LOW + 1 }, (_, i) => HIGH - i);
const GRIDS = [1, 0.5, 0.25, 1 / 3];
const ZOOMS = [16, 24, 40, 64, 96];
const EDGE = 6; // px from a note's right end that resizes it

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
  const area = useRef<HTMLDivElement>(null);
  const beatSec = 60 / tempo.bpm;
  const bar = tempo.beats_per_bar;

  const endBeat = notes.reduce((m, n) => Math.max(m, n.start + n.length), 0);
  const playBeat = (pos - tempo.offset) / beatSec;
  const beats = Math.ceil(Math.max(32, endBeat + 8, playBeat + 4) / bar) * bar;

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
      <div className="roll-view" ref={scroller}>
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
        </div>
      </div>
      <p className="muted small-text">{t.midi.hint}</p>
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

