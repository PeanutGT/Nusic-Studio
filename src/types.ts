import { t } from "./i18n";

export type EngineError = { code: string; message: string; hint: string };

export type Style = {
  id: string;
  name: string;
  name_zh: string | null;
  description: string | null;
  description_zh: string | null;
  /** builtin, user or builtin+user */
  _source: string | null;
  caption: string | null;
  avoid: string | null;
  keys: string[] | null;
  bpm: number | number[] | null;
  loopable: boolean | null;
  duration: { min?: number; default?: number; max?: number } | null;
  instruments: { suggest?: string[]; avoid?: string[] } | null;
};
export type Mood = { id: string; label_zh: string | null; caption: string | null };
export type Instrument = { id: string; label: string };
export type Workflow = { id: string; name_zh: string | null; name: string | null; description_zh: string | null };
export type Overview = {
  styles: Style[];
  moods: Mood[];
  workflows: Workflow[];
  default_workflow: string;
  instruments: Instrument[];
  presets: Record<string, Record<string, unknown>>;
  loudness_presets: LoudnessPreset[];
  tone_presets: TonePreset[];
  default_quality: string;
  tier: string;
  tier_caps: { max_duration?: number; max_batch?: number; lm_model?: string | null } | null;
  problems: string[];
};

export type PlanInput = {
  style: string;
  description: string;
  moods: string[];
  title?: string;
  workflow?: string;
  quality?: string;
  duration?: number;
  bpm?: number;
  key?: string;
  variants?: number;
  seed?: number;
  caption_extra?: string;
  caption_override?: string;
  /** Present = the person's own instrumentation; absent = the style's. */
  instruments?: string[];
  avoid_instruments?: string[];
  engine_params?: Record<string, KnobValue>;
};
export type Params = Record<string, string | number | boolean | null>;
export type Spec = {
  title: string;
  caption: string;
  bpm: number | null;
  key: string | null;
  duration: number;
  quality: string | null;
  warnings: string[];
  variants: number;
  caption_parts: Partial<Record<CaptionPart, string[]>>;
  instruments: { mode: "custom" | "style"; use: string[]; avoid: string[] };
  engine_params?: Record<string, KnobValue>;
};
export type CaptionPart = "override" | "description" | "extra" | "instruments" | "moods" | "style";
export type Plan = {
  spec: Spec;
  params: Params;
  /** Which layer each parameter came from (generation, tier:x, preset:x, engine_overrides, request). */
  sources: Record<string, string>;
  tier: string;
  quality: string;
  warnings: string[];
};

export type KnobValue = string | number | boolean | null;
export type Knob = {
  key: string;
  group: string;
  type: "int" | "float" | "bool" | "choice" | "string";
  min?: number;
  max?: number;
  step?: number;
  unit?: string;
  choices?: (string | null)[];
  label: string;
  help: string;
  layer?: "tier";
  per_request?: boolean;
  value: KnobValue;
  source: string | null;
  path: string | null;
  from_user: boolean;
  adjusted_from: KnobValue;
  user_paths: string[];
};
export type KnobTable = {
  quality: string;
  tier: string;
  groups: Record<string, string>;
  knobs: Knob[];
  warnings: string[];
  presets: Record<string, Record<string, KnobValue>>;
  tiers: Record<string, Record<string, KnobValue>>;
  engine_overrides: Record<string, KnobValue>;
  not_passed: { key: string; label: string }[];
};
export type ConfigView = { config: Record<string, unknown>; user_keys: string[] };

export type QueueJob = {
  id: string;
  title: string;
  status: "queued" | "running" | "done" | "failed" | "cancelled";
  spec: { caption?: string; style?: string; duration?: number };
  created: string;
  phase: string;
  pct: number;
  warnings: string[];
  error: EngineError | null;
  take_id: string | null;
  quality: string | null;
  params: Params | null;
  elapsed_s: number | null;
  cancelling: boolean;
  queue_position: number | null;
};
export type QueueView = { jobs: QueueJob[]; current: string | null };

export type LoudnessPreset = { id: string; label: string | null; lufs: number; true_peak_db: number | null };
/** One automatic-check finding; `at` is seconds into the track. */
export type Issue = { code: string; at: number; end?: number; count?: number; rms_db?: number; hf_pct?: number };
export type TakeExport = {
  variant: number;
  base: string;
  created: string;
  files: string[];
  lufs: number | null;
  true_peak_db: number | null;
  qc: string[];
  issues: Issue[];
  warnings: string[];
};

export type Take = {
  id: string;
  title: string;
  created: string;
  style: string | null;
  quality: string | null;
  duration: number | null;
  bpm: number | null;
  key: string | null;
  moods: string[];
  favorite: boolean;
  rating: number;
  variants: number;
  dir: string;
  files: string[];
  checks: { index: number; file: string; qc: Issue[] | null; stem?: string | null }[];
  exports: TakeExport[];
  picked: number | null;
  /** Caption sent to ACE-Step. */
  caption?: string | null;
  /** Set when the take was made from another one (E5: AI edit or stems) or recorded (E6e). */
  task?: AiTask | RecordTask | null;
};

/** What a take was made from (E5): repaint of a range, cover of a variant, or its stems. */
export type AiTask = {
  type: "repaint" | "cover" | "stems";
  source: { take: string; variant: number; title: string; edits: number };
  start?: number;
  end?: number;
  strength?: number;
  model?: string;
  device?: string;
};

/** A take recorded from an input device (E6e). */
export type RecordTask = { type: "record"; device: string; device_sample_rate: number };

/** One non-destructive edit. Times are seconds on the timeline as it is when the op runs. */
export type EditOp =
  | { op: "delete"; start: number; end: number }
  | { op: "silence"; start: number; end: number }
  | { op: "fade_in"; secs: number }
  | { op: "fade_out"; secs: number }
  | { op: "gain"; db: number; start: number | null; end: number | null }
  | ({ op: "eq" } & EqSettings)
  | ({ op: "fx" } & Effects)
  | { op: "volume"; points: AutoPoint[] }
  | { op: "plugins"; chain: PluginSlot[] };

/** A third-party plugin (E6f) found by a scan. */
export type PluginInfo = { format: "vst3" | "clap"; path: string; id: string; name: string; vendor: string; version: string; instrument: boolean };
/** One plugin in an effect chain; `state` = the plugin's own saved settings (base64), null = its defaults. */
export type PluginSlot = { format: "vst3" | "clap"; path: string; id: string; name: string; state?: string | null; bypass?: boolean };
/** The last plugin scan: extra folders, plugins found, files that failed. */
export type PluginList = { dirs: string[]; plugins: PluginInfo[]; failed: { path: string; error: string }[]; scanned?: string };

/** A volume-automation point (E5): seconds on the timeline it runs on, level in dB (-60 .. +12). */
export type AutoPoint = { t: number; db: number };

/** Tempo, beat grid and key detected in a variant (E5). */
export type Musical = { bpm: number | null; beat_strength: number | null; beats: number[]; keys: { key: string; r: number }[] };

/** A saved version of a mix or edit list (E5). */
export type VersionInfo = { n: number; saved_at: string; label: string; auto: boolean; summary: { tracks?: number; clips?: number; edits?: number } | null };

/** Stem separation state (E5). */
export type StemsStatus = {
  state: "idle" | "installing" | "running" | "done" | "failed" | "cancelled";
  installed: boolean;
  phase: string;
  pct: number;
  source: string | null;
  take_id: string | null;
  device: string | null;
  model: string | null;
  elapsed_s: number | null;
  error: string | null;
  log: string[];
};

/** Audio to MIDI (E7): the add-on job's status, with what the transcription measured. */
export type TranscribeStatus = StemsStatus & {
  mix_id?: string | null;
  /** Optional parts installed with the add-on: "transkun". */
  features?: string[];
  report?: TranscribeReport | null;
};

/** What a transcription measured (also kept with the take, see `transcribe_last`). */
export type TranscribeReport = {
  tempo: { bpm: number; beats_per_bar: number; offset: number };
  /** One row per transcriber result (E7d: a stem may have several; `picked` is the one in the mix, absent before E7d = picked). */
  parts: TranscribePart[];
  /** Transcriber picked per stem (E7d). */
  picks?: Record<string, string>;
  skipped: { stem: string; level_db: number }[];
  gate_db: number;
  elapsed_s: number | null;
  mix?: string;
};

export type TranscribePart = {
  stem: string;
  model: string;
  notes: number;
  low: number | null;
  high: number | null;
  max_polyphony: number;
  level_db: number | null;
  chroma_r: number | null;
  picked?: boolean;
  drums?: boolean;
  program?: number;
  /** Drum hits per GM key. */
  classes?: Record<string, number>;
  /** Hits vs the stem's audio onsets (±50 ms). */
  onset?: { hits: number; onsets: number; precision: number | null; recall: number | null; f1: number | null } | null;
};

/** What transcription does with a kind of stem (E7d, `transcribe_kinds`). */
export type StemKindInfo = {
  id: string;
  label: string;
  family: "kit" | "drum_part" | "pitched" | "residual";
  program: number;
  drum_note: number;
  default_on: boolean;
  /** The default first (piano: Transkun when installed). */
  transcribers: string[];
};

/** EQ (milestone E4): low cut, low shelf, middle bell, high shelf, high cut. Cuts at 0 Hz are off. */
/** Built-in effects (E6c). Each effect is optional; delay and reverb add to the dry signal. */
export type Compressor = { threshold_db: number; ratio: number; attack_ms: number; release_ms: number; knee_db: number; makeup_db: number };
export type Delay = { time_ms: number; feedback: number; mix: number; ping_pong: boolean; high_cut_hz: number };
export type Reverb = { size: number; damping: number; mix: number; predelay_ms: number; width: number };
export type Effects = { compressor?: Compressor; delay?: Delay; reverb?: Reverb };

export type EqSettings = {
  /** The preset the values came from; null once a value is changed by hand. */
  preset: string | null;
  low_cut_hz: number;
  low_db: number;
  low_hz: number;
  mid_db: number;
  mid_hz: number;
  high_db: number;
  high_hz: number;
  high_cut_hz: number;
};
export type TonePreset = { id: string; label: string; eq: EqSettings };

/** The rendered state of one variant after its edits (from edit_open / edit_render). */
/** Spectrogram of a preview (E6a): `cols * rows` levels, column by column, row 0 = lowest frequency, base64. */
export type Spectrogram = { cols: number; rows: number; f_min: number; f_max: number; db_floor: number; duration: number; data: string };

export type EditView = {
  ops: EditOp[];
  sr: number;
  duration: number;
  source_duration: number;
  /** [min, max] per bucket, -1..1. */
  peaks: [number, number][];
  peak_db: number;
  /** Share of the energy above 4 kHz (%), edited and original. */
  hf_pct: number | null;
  source_hf_pct: number | null;
  /** Absolute path of the preview WAV. */
  preview: string;
};

/** One-click master choice (E2): a loudness preset id ("" = the workflow's own target) and a style. */
export type MasterSel = { loudness: string; style: "natural" | "punch" };

/** One side of the master comparison. */
export type MasterMeasure = {
  lufs: number | null;
  true_peak_db: number | null;
  lra: number | null;
  peak_dbfs: number | null;
  duration: number;
  clipped_samples: number;
  head_silence_s: number | null;
  tail_silence_s: number | null;
  issues: Issue[];
};

/** A suggested fix: the finding and the edits that clear it (times on the edited timeline). */
export type MasterFix = { code: "head_silence" | "silence" | "cut_off" | "tail_silence"; at: number; end: number; ops: EditOp[] };

/** From master_preview: the edited variant before and after mastering, with a preview to play. */
export type MasterView = {
  before: MasterMeasure;
  after: MasterMeasure;
  target_lufs: number | null;
  ceiling_db: number | null;
  master: { style: string; gain_db: number; compression_db: number; limiting_db: number } | null;
  applied: string[];
  fixes: MasterFix[];
  fix_all: EditOp[];
  peaks: [number, number][];
  duration: number;
  preview: string;
};

/** Multitrack mix (E3). A clip plays part of one take variant (with its saved edits) at `start` seconds. */
export type MixClip = {
  take: string;
  variant: number;
  start: number;
  offset: number;
  /** null = to the end of the variant */
  length: number | null;
  gain_db: number;
  fade_in: number;
  fade_out: number;
};
export type MixTrack = { name: string; gain_db: number; pan: number; mute: boolean; solo: boolean; eq?: EqSettings | null; fx?: Effects | null; plugins?: PluginSlot[]; automation?: AutoPoint[]; midi?: MidiPart | null; clips: MixClip[] };
/** A MIDI note (E6d): key 0–127, start and length in beats from the first bar. */
export type MidiNote = { pitch: number; start: number; length: number; velocity: number };
/** A MIDI track's instrument and notes (E6d); `soundfont` null = the default bank. */
export type MidiPart = { program: number; drums: boolean; soundfont?: string | null; notes: MidiNote[] };
export type SoundFontStatus = {
  banks: { file: string; mb: number }[];
  default_installed: boolean;
  folder: string;
  downloading: [number, number | null] | null;
  error: string | null;
};

/** A MusicXML score read into MIDI parts (G5); beats are quarter notes from bar 1. */
export type ScoreImport = {
  title: string | null;
  bpm: number | null;
  /** Quarter notes per bar of the first time signature when whole (6/8 → 3). */
  beats_per_bar: number | null;
  key: string | null;
  tempos: { beat: number; bpm: number }[];
  times: { beat: number; beats: number; beat_type: number }[];
  keys: { beat: number; key: string }[];
  pickup_pad: number;
  parts: [string, MidiPart][];
  skipped: { grace: number; cue: number; over_limit: number };
};
/** One spelled note head of the staff view (G5); `pos` 0 = bottom line, 8 = top line. */
export type StaffHead = { pitch: number; letter: number; alter: number; octave: number; pos: number; acc: number | null; tie: boolean };
export type StaffEvent = { start: number; length: number; rest: boolean; value: number; dots: number; triplet: boolean; whole_bar: boolean; heads: StaffHead[]; stem_up: boolean };
export type StaffLayout = { fifths: number; key: string | null; detected: boolean; beats_per_bar: number; bars: number; drums: boolean; staves: { clef: "treble" | "bass"; events: StaffEvent[] }[] };
/** Step input (G5): the cursor in beats and the last entered note. */
export type StepState = { cursor: number; last: MidiNote | null };
export type StepKey =
  | { type: "letter"; letter: string; chord: boolean }
  | { type: "pitch"; pitch: number; chord: boolean }
  | { type: "rest" }
  | { type: "back" }
  | { type: "shift"; semitones: number };

/** Tempo and meter of a mix (E6b); `offset` is where a bar starts, in seconds. */
export type MixTempo = { bpm: number; beats_per_bar: number; offset: number };
export type Mix = {
  id: string;
  name: string;
  tracks: MixTrack[];
  master: { loudness: string | null; style: "natural" | "punch" } | null;
  tempo?: MixTempo | null;
  /** Loop region of the player, seconds (E6b). */
  loop?: [number, number] | null;
  /** AI performances of MIDI tracks still in the queue (G1); each becomes a track when done. */
  pending?: PerformPending[];
  /** Key of the song as key detection spells it ("A minor"), for presets and in-key notes (H2). */
  key?: string | null;
  /** Chord track (H2): chord names at beats from the first bar. */
  chords?: ChordMark[];
};
/** A chord name at a beat of the mix grid (H2, Rust `chords::ChordMark`); "N.C." = no chord. */
export type ChordMark = { beat: number; name: string };
export type ChordPattern = "block" | "arpeggio" | "bass";
/** A preset progression rendered in a key: one chord per bar. */
export type ChordPreset = { id: string; roman: string; chords: string[] };
/** Rust `chords::KeyInfo`. */
export type KeyInfo = { key: string; flats: boolean; scale: number[]; triads: string[]; sevenths: string[]; presets: ChordPreset[] };
/** Rust `chords::Suggestion`. */
export type ChordSuggestion = {
  key: string;
  key_r: number | null;
  chords: { beat: number; name: string; r: number | null }[];
  bars: number;
  mean_r: number | null;
};
/** A queued AI performance of a MIDI track (G1, Rust `perform::Pending`). */
export type PerformPending = { job: string; name: string; strength: number; add?: AddPending | null; accomp?: AccompPending | null };
/** G2 add-one-instrument method (Rust `addtrack::Method`). */
export type AddMethod = "lego" | "turbo_filter";
/** An added instrument on its way into the mix (Rust `addtrack::AddPending`). */
export type AddPending = { instrument: string; method: AddMethod };
/** How an added instrument compares with its source (Rust `addtrack::AddMeasures`). */
export type AddMeasures = {
  instrument: string;
  method: AddMethod;
  bpm: number | null;
  source_bpm: number | null;
  bpm_diff: number | null;
  bpm_ok: boolean | null;
  seconds: number;
  source_seconds: number;
  length_diff_s: number;
  length_ok: boolean;
  lag_s: number | null;
  stem: string | null;
  leak: number | null;
  stem_shares: [string, number][];
};
/** G3 accompaniment method (Rust `accomp::Method`). */
export type AccompMethod = "complete" | "turbo_cover";
/** An accompaniment on its way into the mix (Rust `accomp::AccompPending`). */
export type AccompPending = { classes: string[]; method: AccompMethod };
/** How an accompaniment compares with its source (Rust `accomp::AccompMeasures`, `Compare` flattened). */
export type AccompMeasures = {
  classes: string[];
  method: AccompMethod;
  bpm: number | null;
  source_bpm: number | null;
  bpm_diff: number | null;
  bpm_ok: boolean | null;
  seconds: number;
  source_seconds: number;
  length_diff_s: number;
  length_ok: boolean;
  lag_s: number | null;
  placed: string[];
  silent: string[];
  stem_shares: [string, number][];
  full_only: boolean;
};
/** What `enqueue_add_track` / `enqueue_accomp` return; the editor also gets the new mix. */
export type AddQueued = { pending: PerformPending; estimate_s: number; mix_id?: string; mix_name?: string };
/** The ACE-Step base model download (Rust `basemodel::Status`). */
export type BaseModelStatus = {
  installed: boolean;
  name: string;
  total_bytes: number;
  have_bytes: number;
  downloading: boolean;
  error: string | null;
  folder: string;
  disk_free_gb: number | null;
};
/** How closely a performance follows its MIDI render (Rust `perform::Measures`). */
export type PerformMeasures = {
  strength: number;
  chroma_r: number | null;
  lag_s: number | null;
  lag_beats: number | null;
  bpm: number | null;
  key: string | null;
  source_bpm: number | null;
  source_key: string | null;
};
/** What became of a pending performance (Rust `perform::Settled`). */
export type PerformSettled = PerformPending & {
  track: MixTrack | null;
  take: string | null;
  reason: string | null;
  measures: PerformMeasures | null;
  added: AddMeasures | null;
  /** G3: more tracks placed with `track` (the other stems). */
  more: MixTrack[];
  /** G3: no room for the stems, so the full accompaniment went on one track. */
  full_only: boolean;
  accomp_measures: AccompMeasures | null;
};
export type MixSummary = { id: string; name: string; tracks: number; modified: string };
/** What a clip actually plays: its length and fades after trimming and crossfades. */
export type MixClipView = { found: boolean; length: number; fade_in: number; fade_out: number; source_duration: number; peaks: [number, number][] };
export type MixView = {
  duration: number;
  peaks: [number, number][];
  peak_db: number;
  lufs: number | null;
  true_peak_db: number | null;
  master: { style: string; gain_db: number; compression_db: number; limiting_db: number } | null;
  clips: MixClipView[][];
  missing: string[];
  preview: string;
};
/** H4 mix measurements (`mix_measure`): see `studio/mixhints.rs` for the definitions. */
export type HintBand = { id: string; lo: number; hi: number };
export type HintTrack = {
  track: number;
  lufs: number | null;
  short_term_max: number | null;
  peak_db: number;
  relative_lu: number | null;
  bands_db: (number | null)[];
  bands_pct: number[];
};
export type HintOverlap = { band: number; a: number; b: number; a_db: number; b_db: number; a_pct: number; b_pct: number; gap_db: number; time_pct: number; flagged: boolean };
export type HintTarget = { kind: "gap"; band: number; a: number; b: number } | { kind: "relative"; track: number } | { kind: "export_true_peak" };
export type HintEdit = { kind: "eq"; track: number; eq: EqSettings } | { kind: "gain"; changes: { track: number; from_db: number; to_db: number }[] };
export type HintCut = { track: number; stage: "low_cut" | "bell" | "low_shelf" | "high_shelf"; hz: number; db: number; preset: string | null };
export type HintSuggestion = {
  code: "band_overlap" | "track_quiet" | "track_loud" | "sum_peak";
  target: HintTarget;
  value: number;
  threshold: number;
  expect: "up" | "down";
  overlap?: HintOverlap;
  cut?: HintCut;
  edit: HintEdit;
};
export type MixMeasure = {
  rules: { active_db: number; overlap_min_time_pct: number; overlap_share_min_pct: number; overlap_gap_db: number; quiet_lu: number; loud_lu: number; sum_tp_max_db: number };
  bands: HintBand[];
  tracks: HintTrack[];
  overlaps: HintOverlap[];
  sum: { lufs: number | null; short_term_max: number | null; peak_db: number; bands_db: (number | null)[] };
  export: {
    mastered: boolean;
    target_lufs: number | null;
    ceiling_db: number | null;
    stats: { style: string; gain_db: number; compression_db: number; limiting_db: number } | null;
    measure: MasterMeasure;
  };
  suggestions: HintSuggestion[];
  followed: number | null;
};
export type MixExport = { dir: string; files: string[]; stems: string[]; lufs: number | null; true_peak_db: number | null };

export function errorText(e: unknown): string {
  const err = e as Partial<EngineError>;
  if (err && typeof err === "object" && err.code) {
    return [t.errors[err.code] ?? "", err.message].filter(Boolean).join(" ");
  }
  return String(e);
}

/** Recording (E6e): an input device of the system's audio host. */
export interface RecDevice {
  id: string;
  name: string;
  default: boolean;
}
export type RecChannels = "stereo" | "first" | "second";
export interface RecStatus {
  recording: boolean;
  seconds: number;
  peak_db: number | null;
  full: boolean;
  device: string;
  sample_rate: number;
  overdub: boolean;
  error: string | null;
}
/** A kept recording: a new take, and where it belongs on the mix timeline. */
export interface Recorded {
  take_id: string;
  variant: number;
  seconds: number;
  start: number;
}
