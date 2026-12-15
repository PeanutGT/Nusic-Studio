//! Finer stem separation (milestone E6g) with AI extract (G4, experimental until G0).
//!
//! A *session* belongs to one source (a take variant with its edits, written once as `mix.flac`)
//! and collects *runs*: one model applied to the mix (pass 1: demucs, BS-RoFormer SW), to one
//! stem of an earlier run (pass 2: DrumSep on drums, karaoke on vocals) or — G4 — ACE-Step's
//! base-model `extract` of one class from the "other" stem (or the mix). Every stem a run makes is
//! a *cell* of a grid (rows = stems, columns = runs), measured here against the mix. The person
//! picks one cell per row (or several, averaged), and [`make_take`] writes a new take: the picked
//! stems plus a residual stem = mix − Σ picks, so the variants add up to the mix; the largest
//! sample difference |mix − Σ variants| after encoding is reported.
//!
//! Workers: `resources/finesep_worker.py` runs with ACE-Step's Python and the E5 stem add-on
//! (demucs, julius) on PYTHONPATH; the RoFormer / MDX23C model code is vendored in
//! `resources/finesep/` (ZFTurbo Music-Source-Separation-Training, MIT), so nothing new is
//! installed besides the checkpoints, which are downloaded per model on demand. Audio goes to
//! and from the worker as raw interleaved stereo f32 at the session's rate. The runs of all
//! sessions wait in one list and run one at a time ([`FineSep`]); extract runs go through the
//! ACE-Step queue like any generation and are imported when the session is next opened.
//!
//! Files: `<workspace>/finesep/<id>/session.json`, `mix.flac`, `runs/<run>/<row>.flac`.

use super::addon::{self, Runner, Status};
use super::basemodel;
use super::json::{read_json, write_json};
use super::post::analyze;
use super::post::audio::{self, Audio};
use crate::setup::exec::Cmd;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const SESSION_FILE: &str = "session.json";
pub const MIX_FILE: &str = "mix.flac";
/// A stem whose level (E7 `level_db`: 95th percentile of 400 ms RMS windows) is under this is
/// "silent": it is marked in the grid and a later pass does not run on it (E7's transcription gate).
pub const GATE_DB: f64 = super::transcribe::GATE_DB;
/// Two picked stems whose waveforms correlate above this probably hold the same sound twice.
pub const OVERLAP_R: f64 = 0.3;
pub const RESIDUAL: &str = "residual";
pub const MAX_RUNS: usize = 24;

// ---- catalog --------------------------------------------------------------------------------

/// One row of the grid. A row with a parent holds part of the parent's sound, so a pick may not
/// hold both (that sound would be counted twice).
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Row {
    pub id: &'static str,
    pub label: &'static str,
    pub parent: Option<&'static str>,
}

const fn row(id: &'static str, label: &'static str, parent: Option<&'static str>) -> Row {
    Row { id, label, parent }
}

pub const ROWS: [Row; 18] = [
    row("drums", "鼓", None),
    row("kick", "大鼓", Some("drums")),
    row("snare", "小鼓", Some("drums")),
    row("toms", "筒鼓", Some("drums")),
    row("hihat", "腳踏鈸", Some("drums")),
    row("ride", "疊音鈸", Some("drums")),
    row("crash", "碎音鈸", Some("drums")),
    row("bass", "貝斯", None),
    row("vocals", "人聲", None),
    row("lead_vocals", "主唱", Some("vocals")),
    row("backing_vocals", "和聲", Some("vocals")),
    row("guitar", "吉他", None),
    row("piano", "鋼琴", None),
    row("other", "其他", None),
    row("strings", "弦樂", Some("other")),
    row("brass", "銅管", Some("other")),
    row("woodwinds", "木管", Some("other")),
    row("synth", "合成器", Some("other")),
];

pub fn find_row(id: &str) -> Option<&'static Row> {
    ROWS.iter().find(|r| r.id == id)
}

/// Whether `a` is `b` or lies under it.
pub fn within(a: &str, b: &str) -> bool {
    let mut cur = Some(a);
    while let Some(r) = cur {
        if r == b {
            return true;
        }
        cur = find_row(r).and_then(|r| r.parent);
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arch {
    Demucs,
    BsRoformer,
    MelRoformer,
    Mdx23c,
    /// ACE-Step base model `extract` (G4), through the generation queue.
    Extract,
}

impl Arch {
    pub fn name(self) -> &'static str {
        match self {
            Arch::Demucs => "demucs",
            Arch::BsRoformer => "bs_roformer",
            Arch::MelRoformer => "mel_roformer",
            Arch::Mdx23c => "mdx23c",
            Arch::Extract => "extract",
        }
    }
}

/// Where a checkpoint comes from (verified 2026-12-15 on the Hugging Face API; see the plan).
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Download {
    pub ckpt_url: &'static str,
    pub ckpt_bytes: u64,
    pub ckpt_sha256: &'static str,
    pub config_url: &'static str,
    pub config_bytes: u64,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Model {
    pub id: &'static str,
    pub label: &'static str,
    pub arch: Arch,
    /// What it may run on: "mix" or a row id.
    pub accepts: &'static [&'static str],
    /// (name the model gives the stem, row)
    pub stems: &'static [(&'static str, &'static str)],
    pub download: Option<Download>,
    /// For information (licences are not checked; personal research).
    pub license: &'static str,
    pub note: &'static str,
    /// Measured seconds of work per second of audio on the MSI (RTX 3050 4 GB), GPU and CPU.
    pub measured_per_s: Option<(f64, f64)>,
}

/// The pinned Hugging Face mirror of the community checkpoints (repo `Politrees/UVR_resources`,
/// revision 929e057b; MIT on the repo card, original authors in each model's note).
macro_rules! hf {
    ($path:literal) => {
        concat!("https://huggingface.co/Politrees/UVR_resources/resolve/929e057b81aa49bc2e6490bef8671f47b2c120f6/models/", $path)
    };
}
#[cfg(test)]
const HF: &str = hf!("");

const DEMUCS4: &[(&str, &str)] = &[("drums", "drums"), ("bass", "bass"), ("other", "other"), ("vocals", "vocals")];
const SIX: &[(&str, &str)] = &[("drums", "drums"), ("bass", "bass"), ("other", "other"), ("vocals", "vocals"), ("guitar", "guitar"), ("piano", "piano")];
/// E5 / E7-0 on the MSI: htdemucs 20.7 s GPU, 52.7 s CPU per 120 s; htdemucs_6s 17.5 s GPU;
/// htdemucs_ft 34.1 s GPU.
const DEMUCS_PER_S: (f64, f64) = (20.7 / 120.0, 52.7 / 120.0);

pub const MODELS: [Model; 10] = [
    Model { id: "htdemucs", label: "htdemucs（4 軌）", arch: Arch::Demucs, accepts: &["mix"], stems: DEMUCS4, download: None, license: "MIT", note: "Meta demucs v4；E5 的預設", measured_per_s: Some(DEMUCS_PER_S) },
    Model { id: "htdemucs_ft", label: "htdemucs_ft（4 軌）", arch: Arch::Demucs, accepts: &["mix"], stems: DEMUCS4, download: None, license: "MIT", note: "Meta demucs v4 微調版", measured_per_s: Some((34.1 / 120.0, 52.7 / 120.0 * 4.0)) },
    Model { id: "htdemucs_6s", label: "htdemucs_6s（6 軌）", arch: Arch::Demucs, accepts: &["mix"], stems: SIX, download: None, license: "MIT", note: "Meta demucs v4；吉他與鋼琴從「其他」分出", measured_per_s: Some((17.5 / 120.0, 52.7 / 120.0)) },
    Model {
        id: "bs_roformer_sw",
        label: "BS-RoFormer SW（6 軌）",
        arch: Arch::BsRoformer,
        accepts: &["mix"],
        stems: &[("bass", "bass"), ("drums", "drums"), ("other", "other"), ("vocals", "vocals"), ("guitar", "guitar"), ("piano", "piano")],
        download: Some(Download {
            ckpt_url: hf!("Roformer/BandSplit/model_BandSplit-Roformer_SW_by-jarredou.ckpt"),
            ckpt_bytes: 699_412_152,
            ckpt_sha256: "24e7d35ee9c64415673d3fd33e06a67cac2c103c5df6267ba1576459c775916e",
            config_url: hf!("Roformer/BandSplit/config_BandSplit-Roformer_SW_by-jarredou.yaml"),
            config_bytes: 4_613,
        }),
        license: "未標示（鏡像 repo 標 MIT）",
        note: "BS-RoFormer 6 軌（SW，jarredou 修正版）；原始訓練者與來源未公開，網址可改或自備檔案",
        measured_per_s: None,
    },
    Model {
        id: "mdx23c_drumsep",
        label: "MDX23C DrumSep（鼓 → 6 軌）",
        arch: Arch::Mdx23c,
        accepts: &["drums"],
        stems: &[("kick", "kick"), ("snare", "snare"), ("toms", "toms"), ("hh", "hihat"), ("ride", "ride"), ("crash", "crash")],
        download: Some(Download {
            ckpt_url: hf!("MDX23C/MDX23C-DrumSep-aufr33-jarredou.ckpt"),
            ckpt_bytes: 437_652_699,
            ckpt_sha256: "d2a4aa53eb584d21eead358a4e66d1882ad182911be018f052b5da73be9096d0",
            config_url: hf!("MDX23C/config_drumsep_mdx23c.yaml"),
            config_bytes: 2_417,
        }),
        license: "未標示（鏡像 repo 標 MIT）",
        note: "aufr33 與 jarredou 的 DrumSep（ZFTurbo 預訓練表列出；原檔在 jarredou/models GitHub release）",
        measured_per_s: None,
    },
    Model {
        id: "mel_roformer_karaoke",
        label: "Mel-RoFormer 卡拉 OK（人聲 → 主唱／和聲）",
        arch: Arch::MelRoformer,
        accepts: &["vocals"],
        stems: &[("Vocals", "lead_vocals"), ("Instrumental", "backing_vocals")],
        download: Some(Download {
            ckpt_url: hf!("Roformer/MelBand/mel_band_roformer_karaoke_aufr33_viperx_sdr_10.1956.ckpt"),
            ckpt_bytes: 913_096_801,
            ckpt_sha256: "1de20d459332fe8869aeb01327a31df0032262706e1365114e852dc271779813",
            config_url: hf!("Roformer/MelBand/config_melband_roformer_karaoke_aufr33_viperx_sdr_10.1956.yaml"),
            config_bytes: 1_726,
        }),
        license: "未標示（鏡像 repo 標 MIT）",
        note: "aufr33 與 viperx 的卡拉 OK 模型：輸出主唱，和聲＝輸入 − 主唱",
        measured_per_s: None,
    },
    extract_model(&[("strings", "strings")], "extract_strings", "AI 抽軌：弦樂（實驗性）"),
    extract_model(&[("brass", "brass")], "extract_brass", "AI 抽軌：銅管（實驗性）"),
    extract_model(&[("woodwinds", "woodwinds")], "extract_woodwinds", "AI 抽軌：木管（實驗性）"),
    extract_model(&[("synth", "synth")], "extract_synth", "AI 抽軌：合成器（實驗性）"),
];

const fn extract_model(stems: &'static [(&'static str, &'static str)], id: &'static str, label: &'static str) -> Model {
    Model {
        id,
        label,
        arch: Arch::Extract,
        accepts: &["other", "mix"],
        stems,
        download: None,
        license: "ACE-Step 1.5（Apache-2.0）",
        note: "ACE-Step base 模型的 extract，一次抽一類；需要 base 模型（4.79 GB）",
        measured_per_s: None,
    }
}

pub fn find_model(id: &str) -> Option<&'static Model> {
    MODELS.iter().find(|m| m.id == id)
}

/// The class an extract model pulls out.
pub fn extract_class(m: &Model) -> Option<&'static str> {
    (m.arch == Arch::Extract).then(|| m.stems[0].1)
}

/// Estimated seconds for `seconds` of audio: measured per-second figures (demucs), the base
/// model estimate for extract (not measured, G0), `None` when nothing is known yet.
pub fn estimate_seconds(m: &Model, seconds: f64, gpu: bool) -> Option<f64> {
    if m.arch == Arch::Extract {
        return Some(basemodel::estimate_seconds(seconds).round());
    }
    m.measured_per_s.map(|(g, c)| ((if gpu { g } else { c }) * seconds.max(0.0)).round())
}

// ---- measurements ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Measures {
    /// E7 level: 95th percentile of 400 ms RMS windows, dBFS (the silence gate uses it).
    pub level_db: f64,
    /// RMS of the whole stem, dBFS (full-scale square = 0 dB).
    pub rms_db: f64,
    /// Integrated loudness (EBU R128); `None` for silence.
    pub lufs: Option<f64>,
    /// Energy of the stem / energy of the mix, %.
    pub share_pct: f64,
    /// Pearson correlation of the stem's samples with the rest of the mix (mix − stem). Sources
    /// that are cleanly apart are about uncorrelated (≈ 0); bleed of other sounds into the stem,
    /// or part of the stem's own sound left in the rest, both push it up. `None` when either
    /// side is silent.
    pub r_rest: Option<f64>,
    pub silent: bool,
}

fn energy(a: &Audio) -> f64 {
    a.frames.iter().map(|f| (f[0] as f64).powi(2) + (f[1] as f64).powi(2)).sum()
}

fn db(power_ratio: f64) -> f64 {
    if power_ratio <= 1e-12 { -120.0 } else { (10.0 * power_ratio.log10()).max(-120.0) }
}

fn r2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

fn r3(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

/// Pearson correlation over both channels of `a` and `b` (same length assumed; the shorter wins).
pub fn correlation(a: &Audio, b: &Audio) -> Option<f64> {
    let n = a.frames.len().min(b.frames.len());
    if n == 0 {
        return None;
    }
    let (mut sa, mut sb) = (0.0, 0.0);
    for i in 0..n {
        sa += (a.frames[i][0] + a.frames[i][1]) as f64;
        sb += (b.frames[i][0] + b.frames[i][1]) as f64;
    }
    let (ma, mb) = (sa / (2 * n) as f64, sb / (2 * n) as f64);
    let (mut cov, mut va, mut vb) = (0.0, 0.0, 0.0);
    for i in 0..n {
        for c in 0..2 {
            let (x, y) = (a.frames[i][c] as f64 - ma, b.frames[i][c] as f64 - mb);
            cov += x * y;
            va += x * x;
            vb += y * y;
        }
    }
    // a side this quiet (about -150 dBFS RMS over the whole stem) is silence: no correlation
    let floor = 1e-15 * (2 * n) as f64;
    if va <= floor || vb <= floor {
        return None;
    }
    Some(cov / (va * vb).sqrt())
}

/// `a − b`, sample by sample, as long as `a`.
pub fn minus(a: &Audio, b: &Audio) -> Audio {
    let frames = a.frames.iter().enumerate().map(|(i, f)| match b.frames.get(i) {
        Some(g) => [f[0] - g[0], f[1] - g[1]],
        None => *f,
    });
    Audio { sr: a.sr, frames: frames.collect() }
}

/// The sum of `parts`, `len` frames long.
pub fn sum(sr: u32, len: usize, parts: &[&Audio]) -> Audio {
    let mut frames = vec![[0.0f32; 2]; len];
    for p in parts {
        for (o, f) in frames.iter_mut().zip(&p.frames) {
            o[0] += f[0];
            o[1] += f[1];
        }
    }
    Audio { sr, frames }
}

/// Trim or pad with silence to `len` frames.
pub fn fit(mut a: Audio, len: usize) -> Audio {
    a.frames.resize(len, [0.0; 2]);
    a
}

pub fn measure(stem: &Audio, mix: &Audio) -> Measures {
    let level_db = r2(super::transcribe::level_db(stem));
    let n = stem.frames.len().max(1) as f64;
    let e = energy(stem);
    let rms_db = r2(db(e / (2.0 * n)));
    let me = energy(mix);
    let share_pct = if me > 0.0 { r2(100.0 * e / me) } else { 0.0 };
    Measures {
        level_db,
        rms_db,
        lufs: analyze::integrated(stem).ok().flatten(),
        share_pct,
        r_rest: correlation(stem, &minus(mix, stem)).map(r3),
        silent: level_db < GATE_DB,
    }
}

/// How much of a run's input its stems leave out: energy of input − Σ stems over the input's
/// energy, dB (-120 = they add up exactly).
pub fn leftover_db(input: &Audio, stems: &[&Audio]) -> f64 {
    let rest = minus(input, &sum(input.sr, input.frames.len(), stems));
    let ei = energy(input);
    if ei <= 0.0 { -120.0 } else { r2(db(energy(&rest) / ei)) }
}

/// Largest |mix − Σ parts| over every sample.
pub fn max_sum_error(mix: &Audio, parts: &[&Audio]) -> f64 {
    let s = sum(mix.sr, mix.frames.len(), parts);
    mix.frames.iter().zip(&s.frames).map(|(m, p)| ((m[0] - p[0]).abs()).max((m[1] - p[1]).abs()) as f64).fold(0.0, f64::max)
}

// ---- session ---------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    #[default]
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    /// Not run: its input stem is under the silence gate.
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CellRef {
    pub run: String,
    pub row: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    pub row: String,
    /// The model's own name for the stem.
    pub name: String,
    pub file: String,
    pub measures: Measures,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Run {
    pub id: String,
    pub model: String,
    /// `None` = the session's mix.
    #[serde(default)]
    pub input: Option<CellRef>,
    #[serde(default)]
    pub state: RunState,
    #[serde(default)]
    pub error: Option<String>,
    /// Extract runs: the generation queue's job id.
    #[serde(default)]
    pub job: Option<String>,
    #[serde(default)]
    pub device: Option<String>,
    #[serde(default)]
    pub elapsed_s: Option<f64>,
    #[serde(default)]
    pub estimate_s: Option<f64>,
    #[serde(default)]
    pub cells: Vec<Cell>,
    /// See [`leftover_db`].
    #[serde(default)]
    pub leftover_db: Option<f64>,
}

/// One row of the result: the cells of `runs` in that row, averaged when more than one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pick {
    pub row: String,
    pub runs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Session {
    pub id: String,
    pub created: String,
    /// {take, variant, title, edits}
    pub source: Value,
    pub sr: u32,
    pub frames: usize,
    #[serde(default)]
    pub runs: Vec<Run>,
    /// The last picks, so the grid reopens as it was left.
    #[serde(default)]
    pub picks: Vec<Pick>,
    /// Takes made from this session.
    #[serde(default)]
    pub made: Vec<String>,
}

impl Session {
    pub fn run(&self, id: &str) -> Option<&Run> {
        self.runs.iter().find(|r| r.id == id)
    }

    pub fn run_mut(&mut self, id: &str) -> Option<&mut Run> {
        self.runs.iter_mut().find(|r| r.id == id)
    }

    pub fn cell(&self, c: &CellRef) -> Option<&Cell> {
        self.run(&c.run)?.cells.iter().find(|x| x.row == c.row)
    }

    pub fn seconds(&self) -> f64 {
        if self.sr == 0 { 0.0 } else { self.frames as f64 / self.sr as f64 }
    }

    fn next_run_id(&self) -> String {
        let n = self.runs.iter().filter_map(|r| r.id.strip_prefix('r')?.parse::<u32>().ok()).max().unwrap_or(0);
        format!("r{}", n + 1)
    }
}

pub fn sessions_root(ws: &Path) -> PathBuf {
    ws.join("finesep")
}

pub fn session_dir(ws: &Path, id: &str) -> Result<PathBuf, String> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(format!("bad session id '{id}'"));
    }
    Ok(sessions_root(ws).join(id))
}

pub fn load(dir: &Path) -> Result<Session, String> {
    let v = read_json(&dir.join(SESSION_FILE))?.ok_or_else(|| format!("no session in {}", dir.display()))?;
    serde_json::from_value(v).map_err(|e| format!("session {} is unreadable: {e}", dir.display()))
}

pub fn save(dir: &Path, s: &Session) -> Result<(), String> {
    write_json(&dir.join(SESSION_FILE), &serde_json::to_value(s).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

/// A new session for `mix` (a variant with its edits): writes `mix.flac` and `session.json`.
pub fn create(ws: &Path, mix: &Audio, source: Value) -> Result<Session, String> {
    if mix.frames.is_empty() {
        return Err("the source is empty".into());
    }
    let root = sessions_root(ws);
    std::fs::create_dir_all(&root).map_err(|e| format!("cannot create {}: {e}", root.display()))?;
    let base = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let (mut id, mut n) = (base.clone(), 2);
    while root.join(&id).exists() {
        id = format!("{base}-{n}");
        n += 1;
    }
    let dir = root.join(&id);
    std::fs::create_dir_all(dir.join("runs")).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    audio::encode(mix, &dir.join(MIX_FILE), "flac", &Default::default())?;
    let s = Session {
        id,
        created: chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
        source,
        sr: mix.sr,
        frames: mix.frames.len(),
        ..Default::default()
    };
    save(&dir, &s)?;
    Ok(s)
}

/// Sessions of one take (newest first).
pub fn list(ws: &Path, take: &str) -> Vec<Session> {
    let Ok(rd) = std::fs::read_dir(sessions_root(ws)) else { return vec![] };
    let mut out: Vec<Session> = rd.flatten().filter_map(|e| load(&e.path()).ok()).filter(|s| s.source["take"] == take).collect();
    out.sort_by(|a, b| b.id.cmp(&a.id));
    out
}

pub fn mix_of(dir: &Path) -> Result<Audio, String> {
    audio::decode(&dir.join(MIX_FILE))
}

pub fn cell_path(dir: &Path, run: &str, row: &str) -> PathBuf {
    dir.join("runs").join(run).join(format!("{row}.flac"))
}

/// What a run reads: the mix, or one stem of an earlier run.
pub fn input_audio(dir: &Path, input: Option<&CellRef>) -> Result<Audio, String> {
    match input {
        None => mix_of(dir),
        Some(c) => audio::decode(&cell_path(dir, &c.run, &c.row)),
    }
}

/// What to do with a request for a run.
#[derive(Debug, Clone, PartialEq)]
pub enum Plan {
    Run(Run),
    /// Recorded as skipped: the input stem is silent.
    Skip(Run),
}

/// Check a requested run against the session and the catalog.
pub fn plan_run(s: &Session, model: &str, input: Option<CellRef>) -> Result<Plan, String> {
    let m = find_model(model).ok_or_else(|| format!("unknown model '{model}'"))?;
    if s.runs.len() >= MAX_RUNS {
        return Err(format!("a session holds {MAX_RUNS} runs; start a new one"));
    }
    let mut run = Run { id: s.next_run_id(), model: model.into(), input: input.clone(), ..Default::default() };
    match &input {
        None if m.accepts.contains(&"mix") => {}
        None => return Err(format!("{} runs on a {} stem: pick one from an earlier run", m.id, m.accepts.join(" / "))),
        Some(c) => {
            if !m.accepts.contains(&c.row.as_str()) {
                return Err(format!("{} runs on {}, not on {}", m.id, m.accepts.join(" / "), c.row));
            }
            let src = s.run(&c.run).ok_or_else(|| format!("no run '{}'", c.run))?;
            if src.state != RunState::Done {
                return Err(format!("run {} has not finished", c.run));
            }
            let cell = s.cell(c).ok_or_else(|| format!("run {} has no {} stem", c.run, c.row))?;
            if cell.measures.silent {
                run.state = RunState::Skipped;
                run.error = Some(format!("the {} stem is at {:.1} dBFS, under the {GATE_DB} dBFS gate", c.row, cell.measures.level_db));
                return Ok(Plan::Skip(run));
            }
        }
    }
    run.estimate_s = estimate_seconds(m, s.seconds(), true);
    Ok(Plan::Run(run))
}

/// Check the picks: known rows, finished cells, no row twice, no row with one of its parts.
pub fn check_picks(s: &Session, picks: &[Pick]) -> Result<(), String> {
    if picks.is_empty() {
        return Err("pick at least one stem".into());
    }
    for (i, p) in picks.iter().enumerate() {
        find_row(&p.row).ok_or_else(|| format!("unknown stem '{}'", p.row))?;
        if p.runs.is_empty() {
            return Err(format!("{}: no run picked", p.row));
        }
        for r in &p.runs {
            let c = CellRef { run: r.clone(), row: p.row.clone() };
            if s.run(r).is_none_or(|r| r.state != RunState::Done) || s.cell(&c).is_none() {
                return Err(format!("{}: run {r} has no finished {} stem", p.row, p.row));
            }
        }
        for q in &picks[..i] {
            if q.row == p.row {
                return Err(format!("{} is picked twice", p.row));
            }
            if within(&p.row, &q.row) || within(&q.row, &p.row) {
                return Err(format!("{} and {} overlap (one is part of the other): pick one of them", q.row, p.row));
            }
        }
    }
    Ok(())
}

/// The average of several versions of one stem (a simple ensemble).
pub fn average(versions: &[Audio], len: usize) -> Audio {
    let sr = versions.first().map_or(48_000, |a| a.sr);
    let refs: Vec<&Audio> = versions.iter().collect();
    let mut s = sum(sr, len, &refs);
    let k = versions.len().max(1) as f32;
    for f in &mut s.frames {
        f[0] /= k;
        f[1] /= k;
    }
    s
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PickReport {
    pub row: String,
    pub runs: Vec<String>,
    pub measures: Measures,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Overlap {
    pub a: String,
    pub b: String,
    pub r: f64,
}

/// What a set of picks gives, before (or after) writing it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub picks: Vec<PickReport>,
    pub residual: Measures,
    /// Picked stems whose waveforms correlate above [`OVERLAP_R`].
    pub overlaps: Vec<Overlap>,
    /// After writing: largest |mix − Σ variants| of the encoded files, linear and dBFS.
    #[serde(default)]
    pub sum_max_err: Option<f64>,
    #[serde(default)]
    pub sum_max_err_db: Option<f64>,
}

/// The picked stems (averaged) and the residual that makes them add up to `mix`.
pub fn compose(mix: &Audio, picks: Vec<(String, Vec<Audio>)>) -> (Vec<(String, Audio)>, Audio) {
    let len = mix.frames.len();
    let parts: Vec<(String, Audio)> = picks.into_iter().map(|(row, v)| (row, average(&v, len))).collect();
    let refs: Vec<&Audio> = parts.iter().map(|(_, a)| a).collect();
    let residual = minus(mix, &sum(mix.sr, len, &refs));
    (parts, residual)
}

pub fn report(mix: &Audio, picks: &[Pick], parts: &[(String, Audio)], residual: &Audio) -> Report {
    let mut overlaps = vec![];
    for i in 0..parts.len() {
        for j in i + 1..parts.len() {
            if let Some(r) = correlation(&parts[i].1, &parts[j].1).filter(|r| *r > OVERLAP_R) {
                overlaps.push(Overlap { a: parts[i].0.clone(), b: parts[j].0.clone(), r: r3(r) });
            }
        }
    }
    Report {
        picks: parts
            .iter()
            .map(|(row, a)| PickReport { row: row.clone(), runs: picks.iter().find(|p| &p.row == row).map(|p| p.runs.clone()).unwrap_or_default(), measures: measure(a, mix) })
            .collect(),
        residual: measure(residual, mix),
        overlaps,
        sum_max_err: None,
        sum_max_err_db: None,
    }
}

/// Decode the picked cells.
pub fn load_picks(dir: &Path, picks: &[Pick]) -> Result<Vec<(String, Vec<Audio>)>, String> {
    picks.iter().map(|p| Ok((p.row.clone(), p.runs.iter().map(|r| audio::decode(&cell_path(dir, r, &p.row))).collect::<Result<Vec<_>, String>>()?))).collect()
}

/// Write the picked stems and the residual as a new take (variants in grid order, residual
/// last). The residual is computed from the *decoded* picked files, so the encoded variants add up
/// to the mix within the residual's own 24-bit step; the check decodes everything back.
pub fn make_take(dir: &Path, out_root: &Path, s: &Session, picks: &[Pick]) -> Result<(String, Report), String> {
    check_picks(s, picks)?;
    let mix = mix_of(dir)?;
    let mut ordered: Vec<Pick> = picks.to_vec();
    ordered.sort_by_key(|p| ROWS.iter().position(|r| r.id == p.row).unwrap_or(usize::MAX));
    let (parts, _) = compose(&mix, load_picks(dir, &ordered)?);
    let title_base = s.source["title"].as_str().filter(|t| !t.is_empty()).unwrap_or("track");
    let title = format!("{title_base}（細分軌）");
    let tdir = super::stems::new_take_dir(out_root, &title)?;
    let result = (|| -> Result<(String, Report), String> {
        audio::encode(&mix, &tdir.join("source.wav"), "wav24", &Default::default())?;
        let mut written: Vec<(String, Audio)> = vec![];
        for (row, a) in &parts {
            let f = tdir.join(format!("{row}.flac"));
            audio::encode(a, &f, "flac", &Default::default())?;
            written.push((row.clone(), fit(audio::decode(&f)?, mix.frames.len())));
        }
        let refs: Vec<&Audio> = written.iter().map(|(_, a)| a).collect();
        let residual = minus(&mix, &sum(mix.sr, mix.frames.len(), &refs));
        let rf = tdir.join(format!("{RESIDUAL}.flac"));
        audio::encode(&residual, &rf, "flac", &Default::default())?;
        let residual = fit(audio::decode(&rf)?, mix.frames.len());
        let mut all: Vec<&Audio> = refs.clone();
        all.push(&residual);
        let err = max_sum_error(&mix, &all);
        let mut rep = report(&mix, &ordered, &written, &residual);
        rep.sum_max_err = Some(err);
        rep.sum_max_err_db = Some(r2(if err <= 0.0 { -200.0 } else { 20.0 * err.log10() }));
        let mut variants: Vec<Value> = written.iter().map(|(row, _)| row.as_str()).chain([RESIDUAL]).enumerate()
            .map(|(i, row)| json!({"index": i + 1, "file": format!("{row}.flac"), "seed": 0, "sample_rate": mix.sr, "stem": row}))
            .collect();
        let mut variants_v = Value::Array(std::mem::take(&mut variants));
        let warnings: Vec<String> = super::post::ops::check_variants(&tdir, &mut variants_v, false).into_iter().collect();
        let models: Vec<Value> = ordered
            .iter()
            .map(|p| json!({"row": p.row, "runs": p.runs.iter().map(|r| json!({"run": r, "model": s.run(r).map(|x| x.model.clone())})).collect::<Vec<_>>()}))
            .collect();
        let spec = json!({
            "title": title,
            "duration": (mix.seconds() * 10.0).round() / 10.0,
            "variants": variants_v.as_array().map_or(0, Vec::len),
            "task": {"type": "stems", "model": "finesep", "source": s.source, "src_file": "source.wav",
                     "finesep": {"session": s.id, "picks": models}},
        });
        write_json(&tdir.join("spec.json"), &spec).map_err(|e| e.to_string())?;
        let id = tdir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let meta = json!({
            "id": id, "title": title, "spec": spec, "engine": "finesep", "tier": Value::Null, "quality": Value::Null,
            "params": {}, "warnings": warnings, "effective": {"model": "finesep"},
            "created": chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string(),
            "variants": variants_v, "finesep": serde_json::to_value(&rep).unwrap_or(Value::Null),
        });
        write_json(&tdir.join("meta.json"), &meta).map_err(|e| e.to_string())?;
        Ok((id, rep))
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&tdir);
    }
    result
}

// ---- G4: extract through the generation queue -----------------------------------------------

/// The queue spec of an extract run (base model, 50 steps, CFG; the worker's extract path).
pub fn extract_spec(class: &str, source_title: &str, source: Value, seconds: f64, src_file: &Path) -> Result<Value, String> {
    Ok(json!({
        "title": format!("{source_title}・抽出{}", super::addtrack::label_zh(class)),
        "caption": class.replace('_', " "),
        "duration": (seconds * 10.0).round() / 10.0,
        "variants": 1,
        "seed": -1,
        "instrumental": !super::addtrack::is_vocal(class),
        "engine_params": basemodel::engine_params(),
        "task": {"type": "extract", "track": class, "instruction": basemodel::instruction("extract", &[class])?,
                 "source": source, "src_file": src_file.to_string_lossy(), "finesep": true},
    }))
}

/// Put a finished stem into the session: fit to the mix length, encode, measure.
pub fn import_cell(dir: &Path, mix: &Audio, run: &str, row: &str, name: &str, stem: Audio) -> Result<(Cell, Audio), String> {
    if stem.sr != mix.sr {
        return Err(format!("the {row} stem is at {} Hz, the session at {} Hz", stem.sr, mix.sr));
    }
    let stem = fit(stem, mix.frames.len());
    let path = cell_path(dir, run, row);
    std::fs::create_dir_all(path.parent().unwrap_or(dir)).map_err(|e| e.to_string())?;
    audio::encode(&stem, &path, "flac", &Default::default())?;
    let stem = fit(audio::decode(&path)?, mix.frames.len());
    Ok((Cell { row: row.into(), name: name.into(), file: format!("runs/{run}/{row}.flac"), measures: measure(&stem, mix) }, stem))
}

/// Finish an extract run from the take the queue made.
pub fn settle_extract(dir: &Path, run_id: &str, made: &Audio) -> Result<(), String> {
    let mut s = load(dir)?;
    let mix = mix_of(dir)?;
    let run = s.run(run_id).cloned().ok_or_else(|| format!("no run '{run_id}'"))?;
    let m = find_model(&run.model).ok_or("unknown model")?;
    let class = extract_class(m).ok_or("not an extract run")?;
    let input = input_audio(dir, run.input.as_ref())?;
    let (cell, a) = import_cell(dir, &mix, run_id, class, class, made.clone())?;
    let left = leftover_db(&input, &[&a]);
    let r = s.run_mut(run_id).expect("checked");
    (r.cells, r.leftover_db, r.state, r.error) = (vec![cell], Some(left), RunState::Done, None);
    save(dir, &s)
}

// ---- worker runs -----------------------------------------------------------------------------

/// One run for the worker.
pub struct Job {
    pub python: Vec<String>,
    pub script: PathBuf,
    /// The E5 stem add-on folder (demucs, julius).
    pub site: PathBuf,
    pub dir: PathBuf,
    pub run: String,
    pub model: &'static Model,
    /// Checkpoint and config (RoFormer / MDX23C).
    pub files: Option<(PathBuf, PathBuf)>,
    pub device: String,
}

/// Runs the worker jobs of every session one at a time; `Status` is the current one.
#[derive(Clone, Default)]
pub struct FineSep {
    runner: Runner,
    /// (waiting jobs, a thread is working through them)
    jobs: Arc<Mutex<(VecDeque<Job>, bool)>>,
    /// Session files are read-modify-written by the job thread and the commands.
    pub lock: Arc<Mutex<()>>,
}

impl FineSep {
    pub fn status(&self) -> Status {
        self.runner.status(true)
    }

    pub fn waiting(&self) -> usize {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).0.len()
    }

    pub fn enqueue(&self, job: Job) {
        let mut q = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        q.0.push_back(job);
        if q.1 {
            return;
        }
        q.1 = true;
        let me = self.clone();
        std::thread::spawn(move || {
            loop {
                let next = {
                    let mut q = me.jobs.lock().unwrap_or_else(|e| e.into_inner());
                    let j = q.0.pop_front();
                    if j.is_none() {
                        q.1 = false;
                    }
                    j
                };
                let Some(job) = next else { break };
                me.run_one(job);
            }
        });
    }

    /// Stop the current run and drop the waiting ones (marked cancelled).
    pub fn cancel(&self) {
        let dropped: Vec<Job> = self.jobs.lock().unwrap_or_else(|e| e.into_inner()).0.drain(..).collect();
        for j in dropped {
            self.update(&j.dir, &j.run, |r| (r.state, r.error) = (RunState::Cancelled, None));
        }
        self.runner.cancel();
    }

    fn update(&self, dir: &Path, run: &str, f: impl FnOnce(&mut Run)) {
        let _g = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(mut s) = load(dir)
            && let Some(r) = s.run_mut(run)
        {
            f(r);
            let _ = save(dir, &s);
        }
    }

    fn run_one(&self, job: Job) {
        let session = job.dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.update(&job.dir, &job.run, |r| r.state = RunState::Running);
        let r = self.runner.run_job(session, job.model.id.into(), |runner| work(runner, &job, &self.lock));
        let cancelled = self.runner.status(true).state == addon::State::Cancelled;
        let elapsed = self.runner.status(true).elapsed_s;
        self.update(&job.dir, &job.run, |run| {
            run.elapsed_s = elapsed;
            match r {
                Ok(_) => {}
                Err(_) if cancelled => (run.state, run.error) = (RunState::Cancelled, None),
                Err(e) => (run.state, run.error) = (RunState::Failed, Some(e)),
            }
        });
    }
}

/// The worker's command line.
pub fn worker_argv(job: &Job, input: &Path, sr: u32, out: &Path) -> Vec<String> {
    let mut argv = job.python.clone();
    argv.push(job.script.to_string_lossy().into_owned());
    argv.extend(["--in".into(), input.to_string_lossy().into_owned(), "--sr".into(), sr.to_string(), "--out".into(), out.to_string_lossy().into_owned()]);
    argv.extend(["--arch".into(), job.model.arch.name().into(), "--model".into(), job.model.id.into(), "--device".into(), job.device.clone()]);
    if let Some((ckpt, config)) = &job.files {
        argv.extend(["--ckpt".into(), ckpt.to_string_lossy().into_owned(), "--config".into(), config.to_string_lossy().into_owned()]);
    }
    argv
}

pub fn write_f32(a: &Audio, path: &Path) -> Result<(), String> {
    let bytes: Vec<u8> = a.frames.iter().flatten().flat_map(|s| s.to_le_bytes()).collect();
    std::fs::write(path, bytes).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

pub fn read_f32(path: &Path, sr: u32) -> Result<Audio, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if bytes.len() % 8 != 0 {
        return Err(format!("{}: not stereo float32", path.display()));
    }
    let frames = bytes.chunks_exact(8).map(|c| [f32::from_le_bytes([c[0], c[1], c[2], c[3]]), f32::from_le_bytes([c[4], c[5], c[6], c[7]])]).collect();
    Ok(Audio { sr, frames })
}

fn work(runner: &Runner, job: &Job, lock: &Mutex<()>) -> Result<String, String> {
    let s = load(&job.dir)?;
    let run = s.run(&job.run).cloned().ok_or_else(|| format!("no run '{}'", job.run))?;
    let mix = mix_of(&job.dir)?;
    let input = input_audio(&job.dir, run.input.as_ref())?;
    let rdir = job.dir.join("runs").join(&job.run);
    let tmp = rdir.join("tmp");
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let inp = tmp.join("input.f32");
    write_f32(&input, &inp)?;
    let cmd = Cmd::new(worker_argv(job, &inp, input.sr, &tmp), job.dir.clone()).env("PYTHONPATH", addon::pythonpath(&job.site));
    let result = runner.run_worker(&cmd);
    let result = result.inspect_err(|_| {
        let _ = std::fs::remove_dir_all(&tmp);
    })?;
    runner.set(|st| (st.phase, st.pct, st.device) = ("measuring".into(), 0.95, result["device"].as_str().map(String::from)));
    let mut cells = vec![];
    let mut stems = vec![];
    for (name, row) in job.model.stems {
        let Some(file) = result["files"][*name].as_str() else { continue };
        let a = read_f32(&tmp.join(file), input.sr)?;
        let (cell, a) = import_cell(&job.dir, &mix, &job.run, row, name, a)?;
        cells.push(cell);
        stems.push(a);
    }
    let _ = std::fs::remove_dir_all(&tmp);
    if cells.is_empty() {
        return Err("the worker wrote no stems".into());
    }
    let refs: Vec<&Audio> = stems.iter().collect();
    let left = leftover_db(&input, &refs);
    let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
    let mut s = load(&job.dir)?;
    if let Some(r) = s.run_mut(&job.run) {
        (r.cells, r.leftover_db, r.state, r.error) = (cells, Some(left), RunState::Done, None);
        r.device = result["device"].as_str().map(String::from);
    }
    save(&job.dir, &s)?;
    Ok(s.id)
}

// ---- model files ----------------------------------------------------------------------------

pub fn models_dir(engine_root: &Path) -> PathBuf {
    engine_root.join("finesep").join("models")
}

/// (checkpoint, config) of a model, once downloaded or imported.
pub fn model_files(root: &Path, id: &str) -> (PathBuf, PathBuf) {
    let d = root.join(id);
    (d.join("model.ckpt"), d.join("config.yaml"))
}

pub fn has_files(root: &Path, id: &str) -> bool {
    let (c, y) = model_files(root, id);
    c.is_file() && y.is_file()
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Check a downloaded checkpoint: with the catalog's own URL the size and SHA-256 must match;
/// with a URL the person typed, only that it is not empty (recorded as unverified).
pub fn verify_ckpt(path: &Path, d: &Download, own_url: bool) -> Result<bool, String> {
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if !own_url {
        return if len > 0 { Ok(false) } else { Err("the downloaded checkpoint is empty".into()) };
    }
    if len != d.ckpt_bytes {
        return Err(format!("the checkpoint is {len} bytes, expected {}", d.ckpt_bytes));
    }
    let sum = sha256_file(path)?;
    if sum != d.ckpt_sha256 {
        return Err(format!("the checkpoint's SHA-256 is {sum}, expected {}", d.ckpt_sha256));
    }
    Ok(true)
}

/// Download state of the model files (one model at a time).
#[derive(Debug, Clone, Default, Serialize)]
pub struct DownloadStatus {
    pub model: Option<String>,
    pub done: u64,
    pub total: Option<u64>,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Downloads {
    pub state: Mutex<DownloadStatus>,
    pub cancel: std::sync::atomic::AtomicBool,
}

impl Downloads {
    pub fn status(&self) -> DownloadStatus {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Download (resumable) and verify a model's files into `root/<id>/`. Blocking.
    pub fn install(&self, root: &Path, id: &str, ckpt_url: Option<String>, config_url: Option<String>, fetch: super::basemodel::Fetch) -> Result<(), String> {
        use std::sync::atomic::Ordering;
        let m = find_model(id).ok_or_else(|| format!("unknown model '{id}'"))?;
        let d = m.download.ok_or_else(|| format!("{id} has nothing to download"))?;
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.model.is_some() {
                return Err("another model is downloading".into());
            }
            *st = DownloadStatus { model: Some(id.into()), total: Some(d.ckpt_bytes + d.config_bytes), ..Default::default() };
        }
        self.cancel.store(false, Ordering::Relaxed);
        let ckpt_url = ckpt_url.filter(|u| !u.trim().is_empty()).unwrap_or_else(|| d.ckpt_url.into());
        let config_url = config_url.filter(|u| !u.trim().is_empty()).unwrap_or_else(|| d.config_url.into());
        let r = (|| -> Result<(), String> {
            let dir = root.join(id);
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let (ckpt, config) = model_files(root, id);
            let staged = dir.join("download.ckpt");
            fetch(&config_url, &config, &self.cancel, &mut |_, _| {})?;
            let base = std::fs::metadata(&config).map(|m| m.len()).unwrap_or(0);
            fetch(&ckpt_url, &staged, &self.cancel, &mut |done, _| self.state.lock().unwrap_or_else(|e| e.into_inner()).done = base + done)?;
            let verified = verify_ckpt(&staged, &d, ckpt_url == d.ckpt_url).inspect_err(|_| {
                let _ = std::fs::remove_file(&staged);
            })?;
            std::fs::rename(&staged, &ckpt).map_err(|e| e.to_string())?;
            write_json(&dir.join("source.json"), &json!({"ckpt_url": ckpt_url, "config_url": config_url, "verified": verified})).map_err(|e| e.to_string())
        })();
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.model = None;
        st.error = r.as_ref().err().cloned();
        r
    }
}

/// Use a checkpoint and config the person already has (copied into place).
pub fn import_files(root: &Path, id: &str, ckpt: &Path, config: &Path) -> Result<(), String> {
    let m = find_model(id).ok_or_else(|| format!("unknown model '{id}'"))?;
    if m.download.is_none() {
        return Err(format!("{id} takes no checkpoint file"));
    }
    if !ckpt.is_file() || !config.is_file() {
        return Err("choose both the checkpoint (.ckpt) and its config (.yaml)".into());
    }
    let (c, y) = model_files(root, id);
    std::fs::create_dir_all(root.join(id)).map_err(|e| e.to_string())?;
    std::fs::copy(config, &y).map_err(|e| format!("cannot copy the config: {e}"))?;
    std::fs::copy(ckpt, &c).map_err(|e| format!("cannot copy the checkpoint: {e}"))?;
    write_json(&root.join(id).join("source.json"), &json!({"imported": ckpt.to_string_lossy(), "config": config.to_string_lossy(), "verified": false}))
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f64, amp: f64, secs: f64, phase: f64) -> Audio {
        let sr = 48_000u32;
        let n = (secs * sr as f64) as usize;
        Audio { sr, frames: (0..n).map(|i| { let v = (amp * (2.0 * std::f64::consts::PI * freq * i as f64 / sr as f64 + phase).sin()) as f32; [v, v] }).collect() }
    }

    fn add(a: &Audio, b: &Audio) -> Audio {
        sum(a.sr, a.frames.len(), &[a, b])
    }

    fn noise(amp: f32, secs: f64, seed: u64) -> Audio {
        let mut x = seed;
        let n = (secs * 48_000.0) as usize;
        Audio { sr: 48_000, frames: (0..n).map(|_| { let mut s = [0.0; 2]; for c in &mut s { x ^= x << 13; x ^= x >> 7; x ^= x << 17; *c = amp * ((x % 20001) as f32 / 10000.0 - 1.0); } s }).collect() }
    }

    #[test]
    fn rows_know_their_parents_and_every_model_maps_to_known_rows() {
        assert!(within("kick", "drums") && within("drums", "drums") && !within("drums", "kick") && !within("bass", "drums"));
        assert!(within("strings", "other") && within("backing_vocals", "vocals"));
        for m in &MODELS {
            for (_, row) in m.stems {
                assert!(find_row(row).is_some(), "{} → {row}", m.id);
            }
            for a in m.accepts {
                assert!(*a == "mix" || find_row(a).is_some());
            }
            if let Some(d) = m.download {
                assert!(d.ckpt_url.starts_with(HF) && d.config_url.starts_with(HF), "{}", m.id);
                assert_eq!(d.ckpt_sha256.len(), 64);
            }
        }
        let ids: Vec<&str> = MODELS.iter().map(|m| m.id).collect();
        assert_eq!(ids.len(), ids.iter().collect::<std::collections::BTreeSet<_>>().len(), "unique ids");
        assert_eq!(MODELS.iter().filter_map(extract_class).collect::<Vec<_>>(), ["strings", "brass", "woodwinds", "synth"]);
        assert_eq!(find_model("mdx23c_drumsep").unwrap().stems[3], ("hh", "hihat"));
    }

    #[test]
    fn a_clean_stem_is_uncorrelated_with_the_rest_and_bleed_raises_r() {
        let (a, b) = (noise(0.2, 2.0, 1), noise(0.2, 2.0, 2));
        let mix = add(&a, &b);
        let clean = measure(&a, &mix);
        assert!(clean.r_rest.unwrap().abs() < 0.05, "{clean:?}");
        assert!((clean.share_pct - 50.0).abs() < 3.0, "{clean:?}");
        // 30 % of b leaks into the stem
        let mut b3 = b.clone();
        b3.frames.iter_mut().for_each(|f| (f[0], f[1]) = (f[0] * 0.3, f[1] * 0.3));
        let leaky = measure(&add(&a, &b3), &mix);
        assert!(leaky.r_rest.unwrap() > 0.2, "{leaky:?}");
        // a stem that kept only 70 % of its sound (the rest left in the remainder)
        let mut a7 = a.clone();
        a7.frames.iter_mut().for_each(|f| (f[0], f[1]) = (f[0] * 0.7, f[1] * 0.7));
        assert!(measure(&a7, &mix).r_rest.unwrap() > 0.2);
        // levels
        let sine = tone(440.0, 0.5, 2.0, 0.0);
        let m = measure(&sine, &sine);
        assert!((m.rms_db - 20.0 * (0.5f64 / 2f64.sqrt()).log10()).abs() < 0.05, "{m:?}");
        assert_eq!((m.share_pct, m.r_rest, m.silent), (100.0, None, false));
        assert!(m.lufs.is_some());
        let quiet = measure(&tone(440.0, 0.001, 2.0, 0.0), &sine);
        assert!(quiet.silent && quiet.level_db < GATE_DB);
    }

    #[test]
    fn leftover_and_sum_error_are_measured() {
        let (a, b) = (tone(100.0, 0.3, 1.0, 0.0), tone(330.0, 0.2, 1.0, 0.5));
        let mix = add(&a, &b);
        assert_eq!(leftover_db(&mix, &[&a, &b]), -120.0);
        assert!((leftover_db(&mix, &[&a]) - db(energy(&b) / energy(&mix))).abs() < 0.01);
        assert!(max_sum_error(&mix, &[&a, &b]) < 1e-6);
        assert!((max_sum_error(&mix, &[&a]) - 0.2).abs() < 1e-3);
    }

    fn session_with(runs: Vec<Run>) -> Session {
        Session { id: "s".into(), sr: 48_000, frames: 48_000 * 120, runs, ..Default::default() }
    }

    fn done(id: &str, model: &str, rows: &[&str]) -> Run {
        Run {
            id: id.into(),
            model: model.into(),
            state: RunState::Done,
            cells: rows.iter().map(|r| Cell { row: (*r).into(), name: (*r).into(), file: String::new(), measures: Measures { level_db: -20.0, ..Default::default() } }).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn runs_take_the_right_input_and_silent_stems_are_skipped() {
        let mut s = session_with(vec![done("r1", "htdemucs_6s", &["drums", "bass", "other", "vocals", "guitar", "piano"])]);
        let Plan::Run(r) = plan_run(&s, "bs_roformer_sw", None).unwrap() else { panic!() };
        assert_eq!((r.id.as_str(), r.estimate_s), ("r2", None), "SW is not measured yet");
        let Plan::Run(r) = plan_run(&s, "htdemucs", None).unwrap() else { panic!() };
        assert_eq!(r.estimate_s, Some(21.0), "measured htdemucs: 20.7 s per 120 s on the GPU");
        assert!(plan_run(&s, "mdx23c_drumsep", None).is_err(), "DrumSep needs a drums stem");
        let drums = CellRef { run: "r1".into(), row: "drums".into() };
        assert!(matches!(plan_run(&s, "mdx23c_drumsep", Some(drums.clone())).unwrap(), Plan::Run(_)));
        assert!(plan_run(&s, "mdx23c_drumsep", Some(CellRef { run: "r1".into(), row: "bass".into() })).is_err());
        assert!(plan_run(&s, "nope", None).is_err());
        assert!(plan_run(&s, "mel_roformer_karaoke", Some(CellRef { run: "r9".into(), row: "vocals".into() })).is_err());
        // extract: from "other" or the whole mix
        assert!(matches!(plan_run(&s, "extract_strings", None).unwrap(), Plan::Run(_)));
        let Plan::Run(e) = plan_run(&s, "extract_brass", Some(CellRef { run: "r1".into(), row: "other".into() })).unwrap() else { panic!() };
        assert!(e.estimate_s.unwrap() > 100.0);
        // a silent vocals stem: the karaoke run is recorded as skipped with the level
        s.runs[0].cells[3].measures = Measures { level_db: -58.0, silent: true, ..Default::default() };
        let Plan::Skip(k) = plan_run(&s, "mel_roformer_karaoke", Some(CellRef { run: "r1".into(), row: "vocals".into() })).unwrap() else { panic!() };
        assert_eq!(k.state, RunState::Skipped);
        assert!(k.error.unwrap().contains("-58.0 dBFS"));
        s.runs[0].state = RunState::Running;
        assert!(plan_run(&s, "mdx23c_drumsep", Some(drums)).is_err(), "unfinished input");
    }

    #[test]
    fn picks_refuse_overlaps_duplicates_and_missing_cells() {
        let s = session_with(vec![done("r1", "htdemucs_6s", &["drums", "bass", "other", "vocals", "guitar", "piano"]), done("r2", "mdx23c_drumsep", &["kick", "snare"]), done("r3", "bs_roformer_sw", &["drums", "bass"])]);
        let p = |row: &str, runs: &[&str]| Pick { row: row.into(), runs: runs.iter().map(|r| r.to_string()).collect() };
        assert!(check_picks(&s, &[p("kick", &["r2"]), p("snare", &["r2"]), p("bass", &["r1", "r3"])]).is_ok());
        assert!(check_picks(&s, &[p("drums", &["r1"]), p("kick", &["r2"])]).unwrap_err().contains("overlap"));
        assert!(check_picks(&s, &[p("bass", &["r1"]), p("bass", &["r3"])]).unwrap_err().contains("twice"));
        assert!(check_picks(&s, &[p("guitar", &["r3"])]).is_err(), "r3 has no guitar");
        assert!(check_picks(&s, &[p("cowbell", &["r1"])]).is_err());
        assert!(check_picks(&s, &[p("bass", &[])]).is_err());
        assert!(check_picks(&s, &[]).is_err());
    }

    #[test]
    fn the_residual_makes_the_picks_add_up_and_averages_are_ensembles() {
        let (a, b, c) = (tone(110.0, 0.3, 1.0, 0.0), tone(440.0, 0.2, 1.0, 0.3), tone(1000.0, 0.1, 1.0, 0.7));
        let mix = add(&add(&a, &b), &c);
        // two versions of "a": one exact, one with 10 % of b in it → the average holds 5 %
        let mut b10 = b.clone();
        b10.frames.iter_mut().for_each(|f| (f[0], f[1]) = (f[0] * 0.1, f[1] * 0.1));
        let (parts, residual) = compose(&mix, vec![("bass".into(), vec![a.clone(), add(&a, &b10)]), ("piano".into(), vec![b.clone()])]);
        let refs: Vec<&Audio> = parts.iter().map(|(_, x)| x).chain([&residual]).collect();
        assert!(max_sum_error(&mix, &refs) < 1e-6);
        let expect = minus(&c, &Audio { sr: 48_000, frames: b10.frames.iter().map(|f| [f[0] * 0.5, f[1] * 0.5]).collect() });
        assert!(max_sum_error(&residual, &[&expect]) < 1e-6, "residual = c − 5 % of b");
        let picks = vec![Pick { row: "bass".into(), runs: vec!["r1".into(), "r2".into()] }, Pick { row: "piano".into(), runs: vec!["r1".into()] }];
        let rep = report(&mix, &picks, &parts, &residual);
        assert_eq!(rep.picks[0].runs, ["r1", "r2"]);
        assert!(rep.overlaps.is_empty());
        assert!((rep.residual.share_pct - 100.0 * energy(&residual) / energy(&mix)).abs() < 0.01);
        // the same sound picked twice is flagged
        let (p2, r2_) = compose(&mix, vec![("bass".into(), vec![a.clone()]), ("other".into(), vec![a.clone()])]);
        let rep = report(&mix, &picks, &p2, &r2_);
        assert_eq!((rep.overlaps.len(), rep.overlaps[0].r), (1, 1.0));
    }

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("nusic-finesep-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_session_makes_a_take_whose_variants_add_up_to_the_mix() {
        let ws = temp("take");
        let (a, b, c) = (tone(110.0, 0.4, 1.0, 0.0), tone(440.0, 0.3, 1.0, 0.3), noise(0.05, 1.0, 9));
        let mix = add(&add(&a, &b), &c);
        let s = create(&ws, &mix, json!({"take": "t1", "variant": 2, "title": "Song", "edits": 0})).unwrap();
        let dir = session_dir(&ws, &s.id).unwrap();
        let mix_d = mix_of(&dir).unwrap();
        assert_eq!(mix_d.frames.len(), mix.frames.len());
        // a run with two stems (one too long, one too short: fitted to the mix)
        let mut s = load(&dir).unwrap();
        s.runs.push(Run { id: "r1".into(), model: "htdemucs".into(), state: RunState::Done, ..Default::default() });
        let (ca, _) = import_cell(&dir, &mix_d, "r1", "bass", "bass", fit(a.clone(), 50_000)).unwrap();
        let (cb, _) = import_cell(&dir, &mix_d, "r1", "piano", "piano", fit(b.clone(), 40_000)).unwrap();
        s.runs[0].cells = vec![ca, cb];
        save(&dir, &s).unwrap();
        assert_eq!(list(&ws, "t1").len(), 1);
        assert!(list(&ws, "other").is_empty());
        let picks = vec![Pick { row: "piano".into(), runs: vec!["r1".into()] }, Pick { row: "bass".into(), runs: vec!["r1".into()] }];
        let out = ws.join("output");
        let (id, rep) = make_take(&dir, &out, &s, &picks).unwrap();
        let err = rep.sum_max_err.unwrap();
        assert!(err < 2.0 / (1u32 << 23) as f64, "within a 24-bit step: {err}");
        assert!(rep.sum_max_err_db.unwrap() < -130.0);
        let meta: Value = serde_json::from_str(&std::fs::read_to_string(out.join(&id).join("meta.json")).unwrap()).unwrap();
        let stems: Vec<&str> = meta["variants"].as_array().unwrap().iter().map(|v| v["stem"].as_str().unwrap()).collect();
        assert_eq!(stems, ["bass", "piano", RESIDUAL], "grid order, residual last");
        assert_eq!((meta["spec"]["task"]["type"].as_str(), meta["spec"]["task"]["model"].as_str()), (Some("stems"), Some("finesep")));
        assert_eq!(meta["title"], "Song（細分軌）");
        assert!(out.join(&id).join("source.wav").is_file());
        // bad picks write nothing
        assert!(make_take(&dir, &out, &s, &[Pick { row: "drums".into(), runs: vec!["r1".into()] }]).is_err());
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn extract_runs_are_base_model_specs_and_settle_into_the_session() {
        let ws = temp("extract");
        let mix = add(&tone(220.0, 0.3, 1.0, 0.0), &tone(660.0, 0.2, 1.0, 0.0));
        let s = create(&ws, &mix, json!({"take": "t", "variant": 1, "title": "Song"})).unwrap();
        let dir = session_dir(&ws, &s.id).unwrap();
        let src = super::super::aiedit::write_source(&mix, &ws.join("cache"), "x").unwrap();
        let mut spec = extract_spec("strings", "Song", json!({"finesep": s.id}), 1.0, &src).unwrap();
        assert_eq!(spec["engine_params"]["dit_model"], basemodel::NAME);
        assert_eq!(spec["task"]["instruction"], "Extract the STRINGS track from the audio:");
        std::fs::create_dir_all(ws.join("take")).unwrap();
        let req = super::super::aiedit::adopt_source(&mut spec, &ws.join("take")).unwrap().unwrap();
        assert_eq!((req["type"].as_str(), req["track"].as_str()), (Some("extract"), Some("strings")));
        let mut s = load(&dir).unwrap();
        let Plan::Run(mut run) = plan_run(&s, "extract_strings", None).unwrap() else { panic!() };
        run.job = Some("job-1".into());
        s.runs.push(run);
        save(&dir, &s).unwrap();
        settle_extract(&dir, "r1", &tone(660.0, 0.2, 0.9, 0.0)).unwrap();
        let s = load(&dir).unwrap();
        let r = s.run("r1").unwrap();
        assert_eq!((r.state, r.cells.len(), r.cells[0].row.as_str()), (RunState::Done, 1, "strings"));
        assert!(r.leftover_db.unwrap() < -1.0 && r.leftover_db.unwrap() > -10.0, "{:?}", r.leftover_db);
        assert!(r.cells[0].measures.share_pct > 20.0);
        // another rate is refused rather than played at the wrong speed
        let mut s2 = s.clone();
        s2.runs[0].state = RunState::Queued;
        save(&dir, &s2).unwrap();
        assert!(settle_extract(&dir, "r1", &Audio { sr: 44_100, frames: vec![[0.0; 2]; 100] }).is_err());
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn raw_audio_round_trips_and_the_worker_gets_its_arguments() {
        let d = temp("raw");
        let a = tone(300.0, 0.5, 0.1, 0.2);
        write_f32(&a, &d.join("x.f32")).unwrap();
        assert_eq!(read_f32(&d.join("x.f32"), a.sr).unwrap().frames, a.frames);
        std::fs::write(d.join("odd.f32"), [0u8; 12]).unwrap();
        assert!(read_f32(&d.join("odd.f32"), 48_000).is_err());
        let job = Job {
            python: vec!["py".into()],
            script: "w.py".into(),
            site: "site".into(),
            dir: d.clone(),
            run: "r1".into(),
            model: find_model("mdx23c_drumsep").unwrap(),
            files: Some(("m.ckpt".into(), "c.yaml".into())),
            device: "cuda".into(),
        };
        let argv = worker_argv(&job, Path::new("in.f32"), 48_000, Path::new("out"));
        assert_eq!(argv[..2], ["py", "w.py"]);
        let joined = argv.join(" ");
        assert!(joined.contains("--sr 48000") && joined.contains("--arch mdx23c") && joined.contains("--ckpt m.ckpt --config c.yaml") && joined.contains("--device cuda"), "{joined}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn checkpoints_are_verified_by_size_and_sha256_unless_the_url_was_changed() {
        let d = temp("verify");
        let f = d.join("m.ckpt");
        std::fs::write(&f, b"abc").unwrap();
        let mut dl = MODELS[3].download.unwrap();
        dl.ckpt_bytes = 3;
        dl.ckpt_sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(verify_ckpt(&f, &dl, true), Ok(true));
        dl.ckpt_sha256 = "00";
        assert!(verify_ckpt(&f, &dl, true).unwrap_err().contains("SHA-256"));
        dl.ckpt_bytes = 4;
        assert!(verify_ckpt(&f, &dl, true).unwrap_err().contains("bytes"));
        assert_eq!(verify_ckpt(&f, &dl, false), Ok(false), "a URL the person typed is not verified");
        // a download through a stand-in fetch, then the files are found
        let root = d.join("models");
        let downloads = Downloads::default();
        let fetch = |_url: &str, dest: &Path, _c: &std::sync::atomic::AtomicBool, p: &mut dyn FnMut(u64, Option<u64>)| -> Result<(), String> {
            std::fs::write(dest, b"abc").unwrap();
            p(3, Some(3));
            Ok(())
        };
        assert!(downloads.install(&root, "bs_roformer_sw", None, None, &fetch).unwrap_err().contains("bytes"), "real size expected");
        assert!(!has_files(&root, "bs_roformer_sw"));
        downloads.install(&root, "bs_roformer_sw", Some("https://example.org/sw.ckpt".into()), None, &fetch).unwrap();
        assert!(has_files(&root, "bs_roformer_sw"));
        assert!(downloads.status().model.is_none());
        assert!(downloads.install(&root, "htdemucs", None, None, &fetch).is_err(), "demucs downloads its own weights");
        // the person's own files
        import_files(&root, "mdx23c_drumsep", &f, &f).unwrap();
        assert!(has_files(&root, "mdx23c_drumsep"));
        assert!(import_files(&root, "mdx23c_drumsep", &d.join("missing"), &f).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A stand-in worker: splits its input into 70 % "drums" and 30 % "bass" (htdemucs names),
    /// or fails for htdemucs_ft.
    #[test]
    fn queued_runs_go_through_the_worker_one_after_another() {
        let Some(py) = python() else { return };
        let ws = temp("worker");
        let script = ws.join("fake.py");
        std::fs::write(
            &script,
            r#"
import argparse, array, json, os, sys
ap = argparse.ArgumentParser()
for a in ("--in", "--sr", "--out", "--arch", "--model", "--device", "--ckpt", "--config"):
    ap.add_argument(a, dest=a[2:])
a = ap.parse_args()
assert os.environ["PYTHONPATH"].split(os.pathsep)[0].endswith("site")
if a.model == "htdemucs_ft":
    print(json.dumps({"event": "error", "code": "oom", "message": "CUDA out of memory"})); sys.exit(1)
x = array.array("f"); x.frombytes(open(getattr(a, "in"), "rb").read())
for name, k in (("drums", 0.7), ("bass", 0.3)):
    array.array("f", [v * k for v in x]).tofile(open(os.path.join(a.out, name + ".f32"), "wb"))
print(json.dumps({"event": "result", "files": {"drums": "drums.f32", "bass": "bass.f32"}, "device": "cpu", "model": a.model, "samplerate": int(a.sr), "frames": len(x) // 2, "elapsed_s": 0.1}))
"#,
        )
        .unwrap();
        let mix = noise(0.3, 1.0, 4);
        let s = create(&ws, &mix, json!({"take": "t", "variant": 1, "title": "Song"})).unwrap();
        let dir = session_dir(&ws, &s.id).unwrap();
        let fs = FineSep::default();
        for model in ["htdemucs", "htdemucs_ft"] {
            // commands change the session under the same lock as the job thread
            let g = fs.lock.lock().unwrap();
            let mut s = load(&dir).unwrap();
            let Plan::Run(run) = plan_run(&s, model, None).unwrap() else { panic!() };
            let id = run.id.clone();
            s.runs.push(run);
            save(&dir, &s).unwrap();
            drop(g);
            fs.enqueue(Job { python: vec![py.clone()], script: script.clone(), site: ws.join("site"), dir: dir.clone(), run: id, model: find_model(model).unwrap(), files: None, device: "cpu".into() });
        }
        for _ in 0..200 {
            let s = load(&dir).unwrap();
            if s.runs.iter().all(|r| matches!(r.state, RunState::Done | RunState::Failed)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let s = load(&dir).unwrap();
        let (ok, bad) = (s.run("r1").unwrap(), s.run("r2").unwrap());
        assert_eq!(ok.state, RunState::Done, "{ok:?}");
        assert_eq!(ok.cells.iter().map(|c| c.row.as_str()).collect::<Vec<_>>(), ["drums", "bass"]);
        assert!((ok.cells[0].measures.share_pct - 49.0).abs() < 0.5, "0.7² of the energy: {:?}", ok.cells[0].measures);
        assert!(ok.leftover_db.unwrap() < -100.0, "70 % + 30 % = the input: {:?}", ok.leftover_db);
        assert_eq!(ok.cells[0].measures.r_rest, Some(1.0), "a scaled copy of the mix correlates fully with the rest");
        assert!(dir.join("runs/r1/drums.flac").is_file() && !dir.join("runs/r1/tmp").exists());
        assert_eq!(bad.state, RunState::Failed);
        assert!(bad.error.as_deref().unwrap_or("").contains("oom"));
        let _ = std::fs::remove_dir_all(&ws);
    }

    fn python() -> Option<String> {
        crate::engine::python::find_on_path("python3").or_else(|| crate::engine::python::find_on_path("python")).map(|p| p.to_string_lossy().into_owned())
    }

    /// The worker's pure parts (chunked overlap-add, raw audio, stem names) with numpy only;
    /// skipped where python or numpy is missing.
    #[test]
    fn the_worker_chunking_reconstructs_its_input() {
        let Some(py) = python() else { return };
        let res = Path::new(env!("CARGO_MANIFEST_DIR")).join("resources");
        let code = r#"
import sys
try:
    import numpy as np
except ImportError:
    print("SKIP"); sys.exit(0)
sys.path.insert(0, sys.argv[1])
import finesep_worker as w
from finesep._compat import Config, filters
rng = np.random.default_rng(0)
for n in (1000, 50000, 123457):
    x = rng.standard_normal((2, n)).astype(np.float32)
    y = w.demix(x, 8192, 4, 2, lambda b: np.stack([b, 0.5 * b], 1))
    assert y.shape == (2, 2, n), y.shape
    assert np.abs(y[0] - x).max() < 1e-5 and np.abs(y[1] - 0.5 * x).max() < 1e-5
c = Config.wrap({"training": {"instruments": ["Vocals", "Instrumental"], "target_instrument": "Vocals"}})
assert w.stem_names(c) == (["Vocals"], "Instrumental")
assert w.fit_length(np.ones((2, 5)), 7).shape == (2, 7)
m = filters.mel(sr=44100, n_fft=2048, n_mels=60)
assert m.shape == (60, 1025) and (m > 0).any(axis=0).sum() > 1000
sys.__stdout__.write("OK\n")
"#;
        let out = std::process::Command::new(&py).arg("-B").arg("-c").arg(code).arg(&res).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success() && (stdout.contains("OK") || stdout.contains("SKIP")), "{stdout}\n{}", String::from_utf8_lossy(&out.stderr));
    }
}
