// EQ math for drawing the tone curve (milestone E4). The audio itself is filtered in Rust
// (src-tauri/src/studio/post/eq.rs); this mirrors its biquad design so the curve matches it.
import { t } from "./i18n";
import type { EqSettings } from "./types";

export const EQ_DB: [number, number] = [-12, 12];
export const LOW_HZ: [number, number] = [30, 1000];
export const MID_HZ: [number, number] = [100, 10000];
export const HIGH_HZ: [number, number] = [1000, 16000];
export const LOW_CUTS = [0, 30, 40, 60, 80, 100, 150, 300];
export const HIGH_CUTS = [0, 3500, 6000, 8000, 12000, 16000];

export const FLAT: EqSettings = {
  preset: null,
  low_cut_hz: 0,
  low_db: 0,
  low_hz: 200,
  mid_db: 0,
  mid_hz: 1000,
  high_db: 0,
  high_hz: 5000,
  high_cut_hz: 0,
};

export const isActive = (e: EqSettings | null | undefined) =>
  !!e && (e.low_cut_hz > 0 || e.low_db !== 0 || e.mid_db !== 0 || e.high_db !== 0 || e.high_cut_hz > 0);

type Bq = { b: [number, number, number]; a: [number, number] };
type Kind = "hp" | "ls" | "bell" | "hs" | "lp";

function design(kind: Kind, f0: number, db: number, q: number, sr: number): Bq {
  const w0 = (2 * Math.PI * f0) / sr;
  const cos = Math.cos(w0);
  const sin = Math.sin(w0);
  const A = 10 ** (db / 40);
  let b: number[];
  let a: number[];
  if (kind === "hp" || kind === "lp") {
    const al = sin / (2 * q);
    const [b0, b1] = kind === "hp" ? [(1 + cos) / 2, -(1 + cos)] : [(1 - cos) / 2, 1 - cos];
    b = [b0, b1, b0];
    a = [1 + al, -2 * cos, 1 - al];
  } else if (kind === "bell") {
    const al = sin / (2 * q);
    b = [1 + al * A, -2 * cos, 1 - al * A];
    a = [1 + al / A, -2 * cos, 1 - al / A];
  } else {
    const k = Math.sqrt(A) * sin * Math.SQRT2;
    const ap = A + 1;
    const am = A - 1;
    if (kind === "ls") {
      b = [A * (ap - am * cos + k), 2 * A * (am - ap * cos), A * (ap - am * cos - k)];
      a = [ap + am * cos + k, -2 * (am + ap * cos), ap + am * cos - k];
    } else {
      b = [A * (ap + am * cos + k), -2 * A * (am + ap * cos), A * (ap + am * cos - k)];
      a = [ap - am * cos + k, 2 * (am - ap * cos), ap - am * cos - k];
    }
  }
  return { b: [b[0] / a[0], b[1] / a[0], b[2] / a[0]], a: [a[1] / a[0], a[2] / a[0]] };
}

function sections(e: EqSettings, sr: number): Bq[] {
  const top = 0.45 * sr;
  const out: Bq[] = [];
  if (e.low_cut_hz > 0 && e.low_cut_hz < top) out.push(design("hp", e.low_cut_hz, 0, Math.SQRT1_2, sr));
  if (e.low_db) out.push(design("ls", Math.min(e.low_hz, top), e.low_db, 0, sr));
  if (e.mid_db) out.push(design("bell", Math.min(e.mid_hz, top), e.mid_db, 1, sr));
  if (e.high_db) out.push(design("hs", Math.min(e.high_hz, top), e.high_db, 0, sr));
  if (e.high_cut_hz > 0 && e.high_cut_hz < top) out.push(design("lp", e.high_cut_hz, 0, Math.SQRT1_2, sr));
  return out;
}

/** Total gain in dB at each frequency. */
export function response(e: EqSettings, freqs: number[], sr = 48000): number[] {
  const s = sections(e, sr);
  return freqs.map((f) => {
    const w = (2 * Math.PI * f) / sr;
    let db = 0;
    for (const { b, a } of s) {
      const nr = b[0] + b[1] * Math.cos(w) + b[2] * Math.cos(2 * w);
      const ni = -(b[1] * Math.sin(w) + b[2] * Math.sin(2 * w));
      const dr = 1 + a[0] * Math.cos(w) + a[1] * Math.cos(2 * w);
      const di = -(a[0] * Math.sin(w) + a[1] * Math.sin(2 * w));
      db += 10 * Math.log10((nr * nr + ni * ni) / (dr * dr + di * di));
    }
    return db;
  });
}

/** Hz as "300 Hz" or "3.5 kHz". */
export const hz = (f: number) => (f >= 1000 ? `${Math.round(f / 100) / 10} kHz` : `${Math.round(f)} Hz`);

const KEYS = ["low_cut_hz", "low_db", "low_hz", "mid_db", "mid_hz", "high_db", "high_hz", "high_cut_hz"] as const;
/** Same sound (the preset name is ignored). */
export const sameEq = (a: EqSettings, b: EqSettings) => KEYS.every((k) => a[k] === b[k]);

const signed = (db: number) => `${db > 0 ? "+" : db < 0 ? "−" : ""}${Math.abs(db).toFixed(1)}`;

/** What an EQ does, as numbers: "低切 30 Hz、中頻 −3.0 dB @ 300 Hz". */
export function eqSummary(e: EqSettings): string {
  const s = t.tone;
  const parts: string[] = [];
  if (e.low_cut_hz > 0) parts.push(`${s.lowCut} ${hz(e.low_cut_hz)}`);
  if (e.low_db) parts.push(`${s.low} ${signed(e.low_db)} dB @ ${hz(e.low_hz)}`);
  if (e.mid_db) parts.push(`${s.mid} ${signed(e.mid_db)} dB @ ${hz(e.mid_hz)}`);
  if (e.high_db) parts.push(`${s.high} ${signed(e.high_db)} dB @ ${hz(e.high_hz)}`);
  if (e.high_cut_hz > 0) parts.push(`${s.highCut} ${hz(e.high_cut_hz)}`);
  return parts.length ? parts.join("、") : s.flat;
}
