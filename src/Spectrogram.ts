/** Spectrogram view of the editor (milestone E6a): Rust computes the levels, this draws them. */
import type { Spectrogram } from "./types";

/** A spectrogram ready to draw: its levels as bytes and as an image (row 0 = top = highest frequency). */
export type SpecImage = { spec: Spectrogram; bytes: Uint8Array; img: HTMLCanvasElement };

// Dark-to-bright colour scale (black, purple, red, orange, pale yellow); byte 0 = floor, 255 = 0 dBFS.
const STOPS: [number, number, number][] = [
  [0, 0, 4],
  [40, 11, 84],
  [101, 21, 110],
  [159, 42, 99],
  [212, 72, 66],
  [245, 125, 21],
  [250, 193, 39],
  [252, 255, 164],
];
const LUT: Uint8ClampedArray = (() => {
  const lut = new Uint8ClampedArray(256 * 3);
  for (let i = 0; i < 256; i++) {
    const p = (i / 255) * (STOPS.length - 1);
    const k = Math.min(STOPS.length - 2, Math.floor(p));
    const f = p - k;
    for (let c = 0; c < 3; c++) lut[i * 3 + c] = STOPS[k][c] + (STOPS[k + 1][c] - STOPS[k][c]) * f;
  }
  return lut;
})();

export function specImage(spec: Spectrogram): SpecImage {
  const bin = atob(spec.data);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  const img = document.createElement("canvas");
  img.width = spec.cols;
  img.height = spec.rows;
  const g = img.getContext("2d");
  if (g) {
    const d = g.createImageData(spec.cols, spec.rows);
    for (let c = 0; c < spec.cols; c++) {
      for (let r = 0; r < spec.rows; r++) {
        const v = bytes[c * spec.rows + r] ?? 0;
        const o = ((spec.rows - 1 - r) * spec.cols + c) * 4;
        d.data[o] = LUT[v * 3];
        d.data[o + 1] = LUT[v * 3 + 1];
        d.data[o + 2] = LUT[v * 3 + 2];
        d.data[o + 3] = 255;
      }
    }
    g.putImageData(d, 0, 0);
  }
  return { spec, bytes, img };
}

/** Frequency (Hz) at a height on the view: 0 = top, 1 = bottom (log axis). */
export function hzAt(spec: Spectrogram, fromTop: number): number {
  const u = 1 - Math.min(1, Math.max(0, fromTop));
  return spec.f_min * Math.pow(spec.f_max / spec.f_min, u);
}

/** Height (0 = top, 1 = bottom) of a frequency on the view. */
export function yOf(spec: Spectrogram, hz: number): number {
  return 1 - Math.log(hz / spec.f_min) / Math.log(spec.f_max / spec.f_min);
}

/** Level in dBFS at a point of the view (fractions of its width and height). */
export function levelAt(s: SpecImage, x: number, fromTop: number): number {
  const { spec, bytes } = s;
  const c = Math.min(spec.cols - 1, Math.max(0, Math.floor(x * spec.cols)));
  const r = Math.min(spec.rows - 1, Math.max(0, Math.floor((1 - fromTop) * spec.rows)));
  return spec.db_floor * (1 - bytes[c * spec.rows + r] / 255);
}

export const fmtHz = (hz: number) => (hz >= 1000 ? `${parseFloat((hz / 1000).toFixed(hz >= 10000 ? 1 : 2))} kHz` : `${Math.round(hz)} Hz`);

/** Labelled frequencies drawn over the view. */
export const SPEC_TICKS = [50, 100, 200, 500, 1000, 2000, 5000, 10000];
