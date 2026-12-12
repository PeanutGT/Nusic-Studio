/**
 * H3 guided flow: the steps, what each needs, and how a choice clears what depended on it.
 * Pure functions over a small state object; the wizard screen (Guided.tsx) only renders and
 * calls the existing commands. The state is a view helper kept in localStorage so the person
 * can leave and come back; everything the flow makes (takes, stems, mixes, exports) is ordinary
 * project data that the rest of the app edits as usual.
 */
import type { Mix, MixTrack, Take } from "./types";

export type Purpose = "game" | "video" | "study" | "song";

/** What a purpose picks among the shipped defaults (A4 workflows, styles, E2 loudness presets). */
export type PurposeDef = {
  /** Workflow id in resources/defaults/workflows: generation defaults (quality, variants, length). */
  workflow: string;
  /** Loudness preset id in config `postprocess.loudness_presets`, used for the one-click master. */
  loudness: string;
  /** The preset's integrated loudness, LUFS (checked against the config by tests/guided_flow.rs). */
  lufs: number;
  /** Suggested styles, first = default. */
  styles: string[];
  /** Export formats of the mix (the workflow's own where it has them). */
  formats: string[];
};

// guided-purposes:start (tests/guided_flow.rs reads these lines)
export const PURPOSES: Record<Purpose, PurposeDef> = {
  game: { workflow: "game-bgm", loudness: "game", lufs: -16, styles: ["rpg-town", "rpg-battle", "chiptune-adventure", "dungeon-ambient", "puzzle-calm", "from-description"], formats: ["ogg", "wav"] },
  video: { workflow: "video-score", loudness: "video", lufs: -14, styles: ["cinematic-emotional", "corporate-upbeat", "cinematic-tension", "epic-trailer", "acoustic-folk", "from-description"], formats: ["wav24", "mp3"] },
  study: { workflow: "focus-session", loudness: "background", lufs: -18, styles: ["lofi", "ambient-focus", "nature-piano", "jazz-cafe", "from-description"], formats: ["mp3"] },
  song: { workflow: "quick", loudness: "video", lufs: -14, styles: ["acoustic-folk", "chill-electronic", "synthwave-drive", "jazz-cafe", "lofi", "from-description"], formats: ["wav24", "mp3"] },
};
// guided-purposes:end

export const PURPOSE_ORDER: Purpose[] = ["game", "video", "study", "song"];

/** Candidates generated per request, so there is something to compare (A/B). */
export const VARIANTS = 2;

export const STEPS = ["purpose", "describe", "generate", "pick", "stems", "mix", "master", "export"] as const;
export type Step = (typeof STEPS)[number];

export type MasterStyle = "natural" | "punch";
/** Punch gets closer to the preset when peaks hold a linear gain back (E2 measurements). */
export const DEFAULT_MASTER_STYLE: MasterStyle = "punch";

export type Exported = { dir: string; files: string[]; lufs: number | null; true_peak_db: number | null };

export type GuidedState = {
  v: 1;
  step: Step;
  purpose: Purpose | null;
  style: string;
  description: string;
  /** Seconds; null = the style's default. */
  duration: number | null;
  /** Queue job of the generation, until its take is known. */
  jobId: string | null;
  takeId: string | null;
  variant: number | null;
  /** Take holding the stems of `takeId` / `variant` (E5), one variant per stem. */
  stemsTake: string | null;
  stemsSkipped: boolean;
  mixId: string | null;
  masterStyle: MasterStyle;
  masterSkipped: boolean;
  exported: Exported | null;
};

export function initial(): GuidedState {
  return {
    v: 1,
    step: "purpose",
    purpose: null,
    style: "",
    description: "",
    duration: null,
    jobId: null,
    takeId: null,
    variant: null,
    stemsTake: null,
    stemsSkipped: false,
    mixId: null,
    masterStyle: DEFAULT_MASTER_STYLE,
    masterSkipped: false,
    exported: null,
  };
}

// ---- what each step needs ----

/** Whether a step can be opened: everything it works on exists. */
export function reachable(s: GuidedState, step: Step): boolean {
  switch (step) {
    case "purpose":
      return true;
    case "describe":
    case "generate":
      return s.purpose != null;
    case "pick":
      return s.purpose != null && s.takeId != null;
    case "stems":
      return reachable(s, "pick") && s.variant != null;
    case "mix":
      return reachable(s, "stems") && (s.stemsTake != null || s.stemsSkipped);
    case "master":
    case "export":
      return reachable(s, "mix") && s.mixId != null;
  }
}

/** Whether the current step is finished, so "next" is allowed. */
export function done(s: GuidedState, step: Step = s.step): boolean {
  const i = STEPS.indexOf(step);
  return i < STEPS.length - 1 && reachable(s, STEPS[i + 1]);
}

/** Steps with a default that "skip" applies (the others are either required or made for you). */
export function canSkip(step: Step): boolean {
  return step === "pick" || step === "stems" || step === "master";
}

export function goTo(s: GuidedState, step: Step): GuidedState {
  return reachable(s, step) ? { ...s, step } : s;
}

export function next(s: GuidedState): GuidedState {
  const i = STEPS.indexOf(s.step);
  return i < STEPS.length - 1 ? goTo(s, STEPS[i + 1]) : s;
}

export function back(s: GuidedState): GuidedState {
  const i = STEPS.indexOf(s.step);
  return i > 0 ? { ...s, step: STEPS[i - 1] } : s;
}

/** Skip the current step with its default: the take's picked (or first) variant, the whole song
 *  on one track, or no master. `defaultVariant` is only used on the pick step. */
export function skip(s: GuidedState, defaultVariant: number | null): GuidedState {
  if (s.step === "pick") return defaultVariant == null ? s : next(setVariant(s, defaultVariant));
  if (s.step === "stems") return next(skipStems(s));
  if (s.step === "master") return next({ ...s, masterSkipped: true, exported: null });
  return s;
}

// ---- choices; each clears what was made from the old value ----

/** Everything made after the generation (take, version, stems, mix, export). */
const fromTake = { takeId: null, variant: null, stemsTake: null, stemsSkipped: false, mixId: null, exported: null } as const;

export function choosePurpose(s: GuidedState, p: Purpose): GuidedState {
  if (s.purpose === p) return s;
  const styles = PURPOSES[p].styles;
  // the master preset follows the purpose: an earlier export no longer matches it
  return { ...s, purpose: p, style: styles.includes(s.style) ? s.style : styles[0], exported: null };
}

export function describe(s: GuidedState, d: Partial<Pick<GuidedState, "style" | "description" | "duration">>): GuidedState {
  return { ...s, ...d };
}

/** A new generation was queued: the next take replaces the old one. */
export function setJob(s: GuidedState, jobId: string): GuidedState {
  return { ...s, ...fromTake, jobId };
}

/** The take to work on (the generation finished, or one picked from the library). */
export function setTake(s: GuidedState, takeId: string): GuidedState {
  return s.takeId === takeId ? s : { ...s, ...fromTake, jobId: null, takeId };
}

export function setVariant(s: GuidedState, variant: number): GuidedState {
  if (s.variant === variant) return s;
  return { ...s, variant, stemsTake: null, stemsSkipped: false, mixId: null, exported: null };
}

export function setStems(s: GuidedState, stemsTake: string): GuidedState {
  if (s.stemsTake === stemsTake) return s;
  return { ...s, stemsTake, stemsSkipped: false, mixId: null, exported: null };
}

export function skipStems(s: GuidedState): GuidedState {
  if (s.stemsSkipped) return s;
  return { ...s, stemsTake: null, stemsSkipped: true, mixId: null, exported: null };
}

/** null = the mix is gone (deleted elsewhere): the mix step makes a new one. */
export function setMix(s: GuidedState, mixId: string | null): GuidedState {
  return s.mixId === mixId ? s : { ...s, mixId, exported: null };
}

export function setMasterStyle(s: GuidedState, masterStyle: MasterStyle): GuidedState {
  return { ...s, masterStyle, masterSkipped: false, exported: null };
}

export function setExported(s: GuidedState, exported: Exported): GuidedState {
  return { ...s, exported };
}

// ---- reading the library ----

/** Takes a generation can start from: not stems, newest first (the library's order). */
export function sourceTakes(takes: Take[]): Take[] {
  return takes.filter((k) => k.task?.type !== "stems");
}

/** The newest stems take made from this take and variant, if any. */
export function findStems(takes: Take[], takeId: string, variant: number): Take | undefined {
  return takes.find((k) => k.task?.type === "stems" && k.task.source.take === takeId && k.task.source.variant === variant);
}

/** The variant a skipped pick uses: the take's own pick, else its first. */
export function defaultVariant(take: Take | undefined): number | null {
  return take ? (take.picked ?? take.checks[0]?.index ?? 1) : null;
}

// ---- the mix and the master ----

/** Demucs order of stem variants (6-stem models add guitar and piano). */
const STEM_ORDER = ["drums", "bass", "other", "vocals", "guitar", "piano"];

function track(name: string, take: string, variant: number): MixTrack {
  return {
    name,
    gain_db: 0,
    pan: 0,
    mute: false,
    solo: false,
    clips: [{ take, variant, start: 0, offset: 0, length: null, gain_db: 0, fade_in: 0, fade_out: 0 }],
  };
}

/**
 * A new mix (no id yet): one named track per stem, each playing the whole stem from 0, or the
 * picked variant on one track when stems were skipped. `names` maps stem ids to track names.
 */
export function buildMix(name: string, s: GuidedState, stems: Take | undefined, names: Record<string, string>, wholeName: string): Mix | null {
  if (s.takeId == null || s.variant == null) return null;
  const tracks = stems
    ? stems.checks.map((c) => {
        const stem = c.stem ?? STEM_ORDER[c.index - 1] ?? "";
        return track(names[stem] ?? `${c.index}`, stems.id, c.index);
      })
    : [track(wholeName, s.takeId, s.variant)];
  return { id: "", name, master: null, tracks };
}

/** The mix with the purpose's master (or none when the master step was skipped). */
export function withMaster(mix: Mix, s: GuidedState): Mix {
  if (!s.purpose || s.masterSkipped) return { ...mix, master: null };
  return { ...mix, master: { loudness: PURPOSES[s.purpose].loudness, style: s.masterStyle } };
}

/** How far a measured loudness is from the target, and whether it is within `tol` LU. */
export function loudnessCheck(lufs: number | null, target: number, tol = 1): { diff: number; ok: boolean } | null {
  if (lufs == null || !Number.isFinite(lufs)) return null;
  const diff = Math.round((lufs - target) * 10) / 10;
  return { diff, ok: Math.abs(diff) <= tol };
}

// ---- keeping it between visits ----

const KEY = "nusic.guided";

/** The saved flow, or a fresh one when nothing (or something unreadable) is stored. */
export function loadState(): GuidedState {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? "null");
    if (v && v.v === 1 && STEPS.includes(v.step)) {
      const s: GuidedState = { ...initial(), ...v };
      if (s.purpose && !(s.purpose in PURPOSES)) return initial();
      // land on the furthest step that still has what it needs
      return reachable(s, s.step) ? s : { ...s, step: "purpose" };
    }
  } catch {
    /* unreadable: start over */
  }
  return initial();
}

export function saveState(s: GuidedState) {
  localStorage.setItem(KEY, JSON.stringify(s));
}

const OPEN_KEY = "nusic.guided.open";
export const loadOpen = () => localStorage.getItem(OPEN_KEY) === "1";
export const saveOpen = (open: boolean) => localStorage.setItem(OPEN_KEY, open ? "1" : "0");
