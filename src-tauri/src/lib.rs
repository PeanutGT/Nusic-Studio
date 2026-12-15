pub mod studio;
pub mod engine;
pub mod settings;
pub mod setup;
pub mod plugin_host;

use engine::{Engine, EngineError, EngineStatus, Launch, gpu};
use serde_json::{Value, json};
use settings::Settings;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use studio::api::Studio;
use studio::plan::PlanInput;
use studio::queue::{Queue, QueueView, RunEnv};
use studio::takes::Library;
use tauri::{Emitter, Manager, State};

/// Version and build info shown in the window, so a tester can tell which build they run.
#[derive(serde::Serialize)]
pub struct AppInfo {
    pub version: &'static str,
    pub target: &'static str,
}

pub fn app_info() -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        target: std::env::consts::OS,
    }
}

struct AppState {
    edit_cache: Arc<studio::edit::Cache>,
    edit_rev: std::sync::atomic::AtomicU64,
    mix_cache: Arc<studio::mix::SourceCache>,
    preview_dir: PathBuf,
    engine: Engine,
    queue: Queue,
    studio: Arc<Studio>,
    settings: Arc<Mutex<Settings>>,
    settings_path: PathBuf,
    worker_script: PathBuf,
    setup: setup::Setup,
    setup_layout: setup::Layout,
    stems: studio::stems::Stems,
    /// Finer stem separation (E6g / G4): worker runs and checkpoint downloads.
    finesep: studio::finesep::FineSep,
    finesep_dl: Arc<studio::finesep::Downloads>,
    /// Download of the ACE-Step base model (G2–G4).
    basemodel: Arc<studio::basemodel::BaseModel>,
    transcriber: studio::transcribe::Transcriber,
    midi_cache: Arc<studio::midi::RenderCache>,
    soundfonts: Arc<studio::soundfont::SoundFonts>,
    recorder: Arc<studio::record::Recorder>,
    /// Last plugin scan (E6f), with the extra folders it covered.
    plugin_list: PathBuf,
    /// A second plugin host for plugin windows (E6f-2), so a window never waits for a render.
    plugin_windows: Arc<studio::plugins::PluginHost>,
}

fn lock_settings(s: &Mutex<Settings>) -> Settings {
    s.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Check the ACE-Step folder and build the worker command line.
fn launch_for(s: &Settings, worker_script: &Path) -> Result<(Launch, PathBuf), EngineError> {
    if s.ace_step_dir.trim().is_empty() {
        return Err(EngineError::new("ace_dir_unset", "ACE-Step folder is not set", ""));
    }
    let ace_dir = PathBuf::from(s.ace_step_dir.trim());
    if !ace_dir.join("acestep").is_dir() {
        return Err(EngineError::new("ace_dir_invalid", format!("not an ACE-Step folder: {}", ace_dir.display()), ""));
    }
    let mut cmd = engine::python::find_ace_python(&ace_dir)
        .ok_or_else(|| EngineError::new("no_python", "cannot find ACE-Step's Python (.venv, python_embedded or uv)", ""))?;
    let program = cmd.remove(0);
    cmd.push(worker_script.to_string_lossy().into_owned());
    cmd.push("--serve".into());
    Ok((Launch { program, args: cmd, cwd: ace_dir.clone() }, ace_dir))
}

/// The hardware tier for this config: forced in `hardware.tier`, else from the card's VRAM.
fn current_tier(cfg: &Value) -> String {
    studio::config::resolve_tier(cfg, gpu::query().map(|g| g.total_gb)).0
}

fn err(e: String) -> EngineError {
    EngineError::new("studio", e, "")
}

impl AppState {
    fn settings(&self) -> Settings {
        lock_settings(&self.settings)
    }

    fn ws(&self) -> PathBuf {
        PathBuf::from(self.settings().workspace_dir)
    }

    fn tier(&self) -> Result<String, EngineError> {
        let (cfg, _) = self.studio.config(&self.ws()).map_err(err)?;
        Ok(current_tier(&cfg))
    }

    fn library(&self) -> Result<Library, EngineError> {
        let ws = self.ws();
        let (cfg, _) = self.studio.config(&ws).map_err(err)?;
        Ok(Library { out_root: studio::pipeline::output_root(&cfg, &ws), ws })
    }
}

#[tauri::command]
fn get_app_info() -> AppInfo {
    app_info()
}

#[tauri::command]
fn get_settings(state: State<AppState>) -> Settings {
    state.settings()
}

#[tauri::command]
fn save_settings(state: State<AppState>, settings: Settings) -> Result<(), EngineError> {
    settings::save(&state.settings_path, &settings)
        .map_err(|e| EngineError::new("settings_save", format!("cannot save settings: {e}"), ""))?;
    *state.settings.lock().unwrap_or_else(|e| e.into_inner()) = settings;
    Ok(())
}

#[tauri::command]
fn engine_status(state: State<AppState>) -> EngineStatus {
    state.engine.status()
}

#[tauri::command]
fn engine_log(state: State<AppState>) -> Vec<String> {
    state.engine.log_tail()
}

#[tauri::command]
fn gpu_info() -> Option<gpu::GpuInfo> {
    gpu::query()
}

/// Styles, moods, workflows, instruments, quality presets, tier and config problems.
#[tauri::command]
async fn studio_overview(state: State<'_, AppState>) -> Result<Value, EngineError> {
    let tier = state.tier()?;
    state.studio.overview(&state.ws(), &tier).map_err(err)
}

/// Preview a request: spec, caption, warnings and the engine parameters it would use.
#[tauri::command]
async fn plan_track(state: State<'_, AppState>, input: PlanInput) -> Result<Value, EngineError> {
    let tier = state.tier()?;
    state.studio.plan(&state.ws(), &input, &tier).map_err(err)
}

/// Plan the request and put it in the queue. Returns the job id.
#[tauri::command]
async fn enqueue(state: State<'_, AppState>, input: PlanInput) -> Result<String, EngineError> {
    let spec = state.studio.spec(&state.ws(), &input).map_err(err)?;
    state.queue.submit(spec)
}

/// AI edit (E5): regenerate a section (repaint) or the whole variant in another style (cover).
/// Renders the variant with its edits as the source, then queues a normal job that makes a new take.
#[tauri::command]
async fn enqueue_ai_edit(state: State<'_, AppState>, input: studio::aiedit::AiEditInput) -> Result<String, EngineError> {
    let take = state.library()?.get(&input.id).ok_or_else(|| err(format!("unknown take '{}'", input.id)))?;
    let src = variant_path(&take, input.variant)?;
    let cache = state.edit_cache.clone();
    let dir = state.ws().join("cache").join("ai-src");
    let name = format!("{}-{}", chrono::Local::now().format("%Y%m%d-%H%M%S%3f"), input.variant);
    let spec = tauri::async_runtime::spawn_blocking(move || {
        let audio = cache.decode(&src)?;
        let edited = studio::edit::render(&audio, &input.ops)?;
        studio::aiedit::check(&input, edited.seconds())?;
        let file = studio::aiedit::write_source(&edited, &dir, &name)?;
        studio::aiedit::build_spec(&take, &input, edited.seconds(), &file).inspect_err(|_| {
            let _ = std::fs::remove_file(&file);
        })
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(|e| EngineError::new("ai_edit", e, ""))?;
    state.queue.submit(spec)
}

/// Score → AI performance (G1): render the MIDI track with its SoundFont and queue one cover per
/// strength. The returned entries go into the mix's `pending` list.
#[tauri::command]
async fn enqueue_perform(state: State<'_, AppState>, input: studio::perform::PerformInput) -> Result<Vec<studio::perform::Pending>, EngineError> {
    let fail = |e: String| EngineError::new("perform", e, "");
    let strengths = studio::perform::check(&input).map_err(fail)?;
    let ws = state.ws();
    let part = input.mix.tracks[input.track].midi.clone().unwrap_or_default();
    let sfs = state.soundfonts.clone();
    let dir = ws.join("cache").join("ai-src");
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%3f").to_string();
    let specs = tauri::async_runtime::spawn_blocking(move || {
        let bank = sfs.get(&ws, part.soundfont.as_deref())?;
        let tempo = studio::mix::tempo_or_default(&input.mix);
        let audio = studio::midi::render(&part, &tempo, studio::mix::MIDI_ONLY_SR, &bank)?;
        studio::perform::check_length(audio.seconds())?;
        // one copy per job: each take keeps its own source.wav
        strengths
            .iter()
            .enumerate()
            .map(|(i, &s)| {
                let file = studio::aiedit::write_source(&audio, &dir, &format!("{stamp}-perform-{i}"))?;
                Ok((s, studio::perform::build_spec(&input, s, audio.seconds(), &file)))
            })
            .collect::<Result<Vec<_>, String>>()
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(fail)?;
    let mut out = vec![];
    for (strength, spec) in specs {
        let name = spec["title"].as_str().unwrap_or_default().to_string();
        let job = state.queue.submit(spec)?;
        out.push(studio::perform::Pending { job, name, strength, add: None, accomp: None });
    }
    Ok(out)
}

/// Settle a mix's pending results: finished ones become tracks, failed ones are dropped with the
/// reason. G1 performances are measured against their MIDI render (`perform.json`); G2 added
/// instruments against their source (`addtrack.json`). A finished G2 turbo cover is first
/// separated into stems (E5); it waits here until its target stem exists. A finished G3
/// accompaniment is separated too and its chosen stems become tracks (or, without room for them,
/// the full accompaniment one track); it is measured against its source (`accomp.json`).
#[tauri::command]
async fn perform_settle(state: State<'_, AppState>, mix: studio::mix::Mix) -> Result<Vec<studio::perform::Settled>, EngineError> {
    use studio::accomp;
    use studio::addtrack::{self, Method, Next, Separation};
    use studio::perform::{JobState, Pending};
    use studio::queue::QStatus;
    if mix.pending.is_empty() {
        return Ok(vec![]);
    }
    let (view, lib) = (state.queue.view(), state.library()?);
    let (stems, site, python) = (state.stems.clone(), stems_site(&state), ace_python(&state).ok());
    let (script, cache, ws) = (state.worker_script.with_file_name("stems_worker.py"), state.edit_cache.clone(), state.ws());
    tauri::async_runtime::spawn_blocking(move || {
        let first_variant = |take: &str| lib.get(take).and_then(|t| t["variants"].as_array()?.first()?["index"].as_i64());
        let done = |take: String| match first_variant(&take) {
            Some(variant) => JobState::Done { take, variant },
            None => JobState::Gone(format!("the take '{take}' has no audio")),
        };
        let queue_state = |job: &str| match view.jobs.iter().find(|j| j.id == job) {
            Some(j) => match (&j.status, &j.take_id) {
                (QStatus::Queued | QStatus::Running, _) => JobState::Waiting,
                (QStatus::Done, Some(take)) => done(take.clone()),
                (QStatus::Cancelled, _) => JobState::Gone("cancelled".into()),
                _ => JobState::Gone(j.error.as_ref().map_or("failed".into(), |e| e.message.clone())),
            },
            // not in this session's queue (the app restarted): look for its take
            None => match lib.list().iter().filter_map(|t| t["id"].as_str()).find(|id| lib.get(id).is_some_and(|m| m["job"] == job)) {
                Some(take) => done(take.to_string()),
                None => JobState::Gone("the job is gone (the app was restarted before it finished)".into()),
            },
        };
        let turbo = |p: &Pending| p.add.as_ref().is_some_and(|a| a.method == Method::TurboFilter);
        let listing = if mix.pending.iter().any(|p| turbo(p) || p.accomp.is_some()) { lib.list() } else { vec![] };
        // G2 turbo / G3: separate the finished generation, then place its stems
        let separate = |cover: &str, model: &str| -> Result<(), String> {
            let python = python.clone().ok_or("cannot find ACE-Step's Python for the stem separation")?;
            let take = lib.get(cover).ok_or_else(|| format!("unknown take '{cover}'"))?;
            let variant = first_variant(cover).ok_or("the cover has no audio")?;
            let path = variant_path(&take, variant).map_err(|e| e.message)?;
            let source = studio::stems::edited_source(&cache, &path, &[])?;
            // a generation holds the GPU: separate on the CPU meanwhile rather than compete for VRAM
            let device = if view.current.is_some() { "cpu" } else { "auto" };
            let input = studio::stems::StemsInput { id: cover.into(), variant, ops: vec![], model: Some(model.into()), device: Some(device.into()) };
            stems.start(studio::stems::Job { python, script: script.clone(), site: site.clone(), out_root: lib.out_root.clone(), ws: ws.clone(), take, source, input })
        };
        let state_of = |p: &Pending, free: usize| {
            let s = queue_state(&p.job);
            if let (Some(acc), JobState::Done { take: made, variant }) = (p.accomp.as_ref(), &s) {
                let (model, want) = accomp::wanted_stems(&acc.classes);
                let (full, wanted) = ((made.clone(), *variant), want.len());
                if free < wanted {
                    // no room for the stems: the full accompaniment goes on one track
                    return JobState::Accomp { full, stems: None, wanted };
                }
                let found = addtrack::find_separation(&listing, made, model);
                return match addtrack::separation(made, model, found, &stems.status(&site)) {
                    Separation::Ready(id) => {
                        let pairs = lib.get(id).map(|m| addtrack::stems_of(&m)).unwrap_or_default();
                        JobState::Accomp { full, stems: Some((id.to_string(), accomp::to_place(&acc.classes, &pairs))), wanted }
                    }
                    Separation::Wait => JobState::Waiting,
                    Separation::Fail(why) => JobState::Gone(why),
                    Separation::Separate(model) => match separate(made, model) {
                        Ok(()) => JobState::Waiting,
                        Err(e) => JobState::Gone(e),
                    },
                };
            }
            let (Some(add), JobState::Done { take: cover, .. }) = (p.add.as_ref().filter(|_| turbo(p)), &s) else { return s };
            let (model, _) = addtrack::target_stem(&add.instrument);
            let found = addtrack::find_separation(&listing, cover, model);
            let pairs = found.and_then(|id| lib.get(id)).map(|m| addtrack::stems_of(&m)).unwrap_or_default();
            match addtrack::after_cover(&add.instrument, cover, found.map(|id| (id, pairs.as_slice())), &stems.status(&site)) {
                Next::Place { take, variant } => JobState::Done { take, variant },
                Next::Wait => JobState::Waiting,
                Next::Fail(why) => JobState::Gone(why),
                Next::Separate(model) => match separate(cover, model) {
                    Ok(()) => JobState::Waiting,
                    Err(e) => JobState::Gone(e),
                },
            }
        };
        let free = studio::mix::MAX_TRACKS.saturating_sub(mix.tracks.len());
        let mut settled = studio::perform::settle(&mix.pending, free, state_of);
        let tempo = studio::mix::tempo_or_default(&mix);
        let decode = |p: &Path| studio::post::audio::decode(p);
        let decode_stems = |take: &Value| -> Vec<(String, studio::post::audio::Audio)> {
            addtrack::stems_of(take).into_iter().filter_map(|(n, v)| Some((n, variant_path(take, v).ok().and_then(|f| decode(&f).ok())?))).collect()
        };
        for s in &mut settled {
            if let Some(acc) = s.accomp.clone() {
                // G3: measure the full accompaniment against its source; leave out silent stems
                let Some(made) = s.take.as_deref().and_then(|id| lib.get(id)) else { continue };
                let Some(v) = first_variant(made["id"].as_str().unwrap_or("")) else { continue };
                let dir = PathBuf::from(made["dir"].as_str().unwrap_or(""));
                let (Ok(full), Ok(src)) = (variant_path(&made, v).map_err(|e| e.message).and_then(|f| decode(&f)), decode(&dir.join("source.wav"))) else { continue };
                let tracks: Vec<studio::mix::Track> = s.track.iter().chain(&s.more).cloned().collect();
                let sep = tracks.first().map(|t| t.clips[0].take.clone()).filter(|id| Some(id.as_str()) != made["id"].as_str()).and_then(|id| lib.get(&id));
                let (all, placed, silent) = match sep {
                    Some(sep) => {
                        let all = decode_stems(&sep);
                        let pairs = addtrack::stems_of(&sep);
                        let stem_of = |t: &studio::mix::Track| pairs.iter().find(|(_, v)| *v == t.clips[0].variant).map(|(n, _)| n.clone()).unwrap_or_default();
                        let names: Vec<String> = tracks.iter().map(stem_of).collect();
                        let (keep, silent) = accomp::split_silent(&names, &addtrack::stem_shares(&all).unwrap_or_default());
                        let mut kept = tracks.iter().filter(|t| keep.contains(&stem_of(t))).cloned();
                        s.track = kept.next();
                        s.more = kept.collect();
                        (Some(all), keep, silent)
                    }
                    None => (None, vec![], vec![]),
                };
                let m = accomp::measure(&src, &full, &acc, all.as_deref(), placed, silent, s.full_only);
                let _ = studio::json::write_json(&dir.join(accomp::REPORT_FILE), &json!(m));
                s.accomp_measures = Some(m);
                continue;
            }
            let Some(take) = s.take.as_deref().and_then(|id| lib.get(id)) else { continue };
            let Some(variant) = s.track.as_ref().map(|t| t.clips[0].variant).or_else(|| first_variant(take["id"].as_str().unwrap_or(""))) else { continue };
            let dir = PathBuf::from(take["dir"].as_str().unwrap_or(""));
            let Ok(res) = variant_path(&take, variant).map_err(|e| e.message).and_then(|f| decode(&f)) else { continue };
            if let Some(add) = s.add.clone() {
                // the generated take keeps the source: the lego take itself, or the cover that was separated
                let made = if add.method == Method::TurboFilter { take["spec"]["task"]["source"]["take"].as_str().and_then(|id| lib.get(id)) } else { Some(take.clone()) };
                let Some(src) = made.and_then(|m| decode(&Path::new(m["dir"].as_str()?).join("source.wav")).ok()) else { continue };
                let all = (add.method == Method::TurboFilter).then(|| decode_stems(&take));
                let m = addtrack::measure(&src, &res, &add, all.as_deref());
                let _ = studio::json::write_json(&dir.join(addtrack::REPORT_FILE), &json!(m));
                s.added = Some(m);
            } else if let Ok(src) = decode(&dir.join("source.wav")) {
                let m = studio::perform::measure(&src, &res, &tempo, s.strength);
                let _ = studio::json::write_json(&dir.join(studio::perform::REPORT_FILE), &json!(m));
                s.measures = Some(m);
            }
        }
        Ok(settled)
    })
    .await
    .map_err(|e| err(e.to_string()))?
}

// ---- add one instrument (G2) and the base model ----------------------------------------------

fn checkpoints(state: &AppState) -> Result<PathBuf, EngineError> {
    let (_, ace_dir) = launch_for(&state.settings(), &state.worker_script)?;
    let (cfg, _) = state.studio.config(&state.ws()).map_err(err)?;
    Ok(studio::pipeline::checkpoints_dir(&cfg, &ace_dir))
}

#[tauri::command]
fn basemodel_status(state: State<AppState>) -> Result<studio::basemodel::Status, EngineError> {
    Ok(state.basemodel.status(&checkpoints(&state)?))
}

/// Start downloading the base model (about 4.8 GB, resumable); progress shows in `basemodel_status`.
#[tauri::command]
fn basemodel_install(state: State<AppState>) -> Result<(), EngineError> {
    if state.basemodel.is_downloading() {
        return Ok(());
    }
    let (bm, ckpt) = (state.basemodel.clone(), checkpoints(&state)?);
    std::thread::spawn(move || {
        let _ = bm.install(&ckpt, &studio::basemodel::endpoint(), &|url, dest, cancel, progress| setup::download::download(url, dest, cancel, progress));
    });
    Ok(())
}

#[tauri::command]
fn basemodel_cancel(state: State<AppState>) {
    state.basemodel.cancel();
}

/// Estimated run time of an added instrument, seconds (before G0 measures it).
#[tauri::command]
fn addtrack_estimate(method: studio::addtrack::Method, seconds: f64) -> f64 {
    studio::addtrack::estimate_seconds(method, seconds)
}

/// The source of a G2/G3 generation, rendered from 0 s: one mix track (MIDI through its
/// SoundFont), the whole mix (before the master), or a take variant. Returns the audio, a title,
/// where it came from (for the spec) and the tempo / key to send.
fn gen_source(
    lib: &Library,
    deps: &MixDeps,
    cache: &studio::edit::Cache,
    mix: Option<&studio::mix::Mix>,
    track: Option<usize>,
    take: Option<&studio::addtrack::TakeSource>,
) -> Result<(studio::post::audio::Audio, String, Value, studio::addtrack::Meta), String> {
    use studio::addtrack::Meta;
    Ok(match (mix, take) {
        (Some(mix), _) => {
            let srcs = deps.sources(mix)?;
            let (audio, title) = match track {
                Some(ti) => {
                    let name = mix.tracks[ti].name.trim();
                    (studio::mix::render_track(mix, ti, &srcs)?, if name.is_empty() { format!("{} 軌 {}", mix.name, ti + 1) } else { name.to_string() })
                }
                None => (studio::mix::render_sum(mix, &srcs)?, if mix.name.trim().is_empty() { "混音".to_string() } else { mix.name.trim().to_string() }),
            };
            let meta = Meta { bpm: mix.tempo.as_ref().map(|t| t.bpm), key: mix.key.clone(), beats_per_bar: mix.tempo.as_ref().map(|t| t.beats_per_bar) };
            (audio, title.clone(), json!({"mix": mix.id, "track": track, "title": title}), meta)
        }
        (None, Some(t)) => {
            let take = lib.get(&t.id).ok_or_else(|| format!("unknown take '{}'", t.id))?;
            let path = variant_path(&take, t.variant).map_err(|e| e.message)?;
            let audio = (*cache.decode(&path)?).clone();
            let title = take["title"].as_str().filter(|s| !s.is_empty()).unwrap_or("track").to_string();
            let sp = &take["spec"];
            let ts = sp["time_signature"].as_str().and_then(|s| s.parse().ok()).or_else(|| sp["time_signature"].as_u64().map(|n| n as u32));
            let meta = Meta { bpm: sp["bpm"].as_f64(), key: sp["key"].as_str().map(String::from), beats_per_bar: ts };
            (audio, title.clone(), json!({"take": t.id, "variant": t.variant, "title": title}), meta)
        }
        _ => unreachable!("checked"),
    })
}

/// Add one instrument (G2): render the source (a mix track, the whole mix, or a take variant)
/// and queue lego (base model) or a turbo cover with solo tags. Mixer: the returned pending entry
/// goes into the mix. Editor: a new mix is made with the variant as its first track and the
/// pending entry, and its id and name are returned.
#[tauri::command]
async fn enqueue_add_track(state: State<'_, AppState>, input: studio::addtrack::AddTrackInput) -> Result<Value, EngineError> {
    use studio::addtrack::{self, Method};
    let fail = |e: String| EngineError::new("addtrack", e, "");
    addtrack::check(&input).map_err(fail)?;
    match input.method {
        Method::Lego if !studio::basemodel::installed(&checkpoints(&state)?) => {
            return Err(fail("the base model is not downloaded yet: download it first (about 4.8 GB)".into()));
        }
        Method::TurboFilter if !studio::stems::installed(&stems_site(&state)) => {
            return Err(fail("the turbo method keeps one stem of a separation: install stem separation first (editor → 分軌)".into()));
        }
        _ => {}
    }
    let (lib, deps, cache) = (state.library()?, MixDeps::of(&state)?, state.edit_cache.clone());
    let dir = state.ws().join("cache").join("ai-src");
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%3f").to_string();
    let inp = input.clone();
    let (spec, take_title) = tauri::async_runtime::spawn_blocking(move || -> Result<(Value, String), String> {
        let (audio, title, source, meta) = gen_source(&lib, &deps, &cache, inp.mix.as_ref(), inp.track, inp.take.as_ref())?;
        addtrack::check_length(audio.seconds())?;
        let file = studio::aiedit::write_source(&audio, &dir, &format!("{stamp}-addtrack"))?;
        Ok((addtrack::build_spec(&inp, &title, source, &meta, audio.seconds(), &file)?, title))
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(fail)?;
    let seconds = spec["duration"].as_f64().unwrap_or(0.0);
    let job = state.queue.submit(spec)?;
    let pending = addtrack::pending(job, &input);
    let estimate_s = addtrack::estimate_seconds(input.method, seconds);
    let Some(t) = &input.take else { return Ok(json!({"pending": pending, "estimate_s": estimate_s})) };
    let name = format!("{take_title}＋{}", addtrack::label_zh(&input.instrument));
    let saved = mix_for_take(&state, t, take_title, name, pending.clone()).map_err(fail)?;
    Ok(json!({"pending": pending, "estimate_s": estimate_s, "mix_id": saved.id, "mix_name": saved.name}))
}

/// Editor entries of G2/G3: a new mix with the variant on track 1 and the result on its way.
fn mix_for_take(state: &AppState, t: &studio::addtrack::TakeSource, track_name: String, name: String, pending: studio::perform::Pending) -> Result<studio::mix::Mix, String> {
    let clip = studio::mix::Clip { take: t.id.clone(), variant: t.variant, start: 0.0, offset: 0.0, length: None, gain_db: 0.0, fade_in: 0.0, fade_out: 0.0 };
    let mix = studio::mix::Mix {
        id: String::new(),
        name,
        tracks: vec![studio::mix::Track { name: track_name, clips: vec![clip], ..Default::default() }],
        master: None,
        tempo: None,
        loop_range: None,
        pending: vec![pending],
        key: None,
        chords: vec![],
    };
    studio::mix::save(&state.ws(), &mix)
}

// ---- complete the accompaniment (G3) ---------------------------------------------------------

/// Before submitting an accompaniment: the estimated run time (generation and separation,
/// before G0 measures it), the demucs model and the stems that will become tracks.
#[tauri::command]
fn accomp_plan(method: studio::accomp::Method, seconds: f64, classes: Vec<String>) -> Value {
    let (model, stems) = studio::accomp::wanted_stems(&classes);
    json!({"estimate_s": studio::accomp::estimate_seconds(method, seconds), "model": model, "stems": stems})
}

/// Complete the accompaniment (G3): render the source (a mix track — audio, recording, G1 result
/// or MIDI through its SoundFont —, the whole mix, or a take variant) and queue ACE-Step
/// complete (base model) or a turbo cover with an accompaniment caption. When it finishes,
/// `perform_settle` separates it and places the stems of the chosen classes. Returns the pending
/// entry (mixer) or, from the editor, the new mix made with the variant as track 1.
#[tauri::command]
async fn enqueue_accomp(state: State<'_, AppState>, input: studio::accomp::AccompInput) -> Result<Value, EngineError> {
    use studio::accomp::{self, Method};
    use studio::addtrack;
    let fail = |e: String| EngineError::new("accomp", e, "");
    let classes = accomp::check(&input).map_err(fail)?;
    // both methods end in a separation
    if !studio::stems::installed(&stems_site(&state)) {
        return Err(fail("the accompaniment is split into stems: install stem separation first (editor → 分軌)".into()));
    }
    if input.method == Method::Complete && !studio::basemodel::installed(&checkpoints(&state)?) {
        return Err(fail("the base model is not downloaded yet: download it first (about 4.8 GB)".into()));
    }
    let (lib, deps, cache) = (state.library()?, MixDeps::of(&state)?, state.edit_cache.clone());
    let dir = state.ws().join("cache").join("ai-src");
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S%3f").to_string();
    let (inp, cls) = (input.clone(), classes.clone());
    let (spec, take_title) = tauri::async_runtime::spawn_blocking(move || -> Result<(Value, String), String> {
        let (audio, title, source, meta) = gen_source(&lib, &deps, &cache, inp.mix.as_ref(), inp.track, inp.take.as_ref())?;
        addtrack::check_length(audio.seconds())?;
        let file = studio::aiedit::write_source(&audio, &dir, &format!("{stamp}-accomp"))?;
        Ok((accomp::build_spec(&inp, &cls, &title, source, &meta, audio.seconds(), &file)?, title))
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(fail)?;
    let seconds = spec["duration"].as_f64().unwrap_or(0.0);
    let job = state.queue.submit(spec)?;
    let pending = accomp::pending(job, &input, &classes);
    let estimate_s = accomp::estimate_seconds(input.method, seconds);
    let Some(t) = &input.take else { return Ok(json!({"pending": pending, "estimate_s": estimate_s})) };
    let saved = mix_for_take(&state, t, take_title.clone(), format!("{take_title}＋伴奏"), pending.clone()).map_err(fail)?;
    Ok(json!({"pending": pending, "estimate_s": estimate_s, "mix_id": saved.id, "mix_name": saved.name}))
}

/// Measurements of the accompaniments placed in a mix: (track indices, measures), one entry per
/// accompaniment. A track belongs to one when its take holds `accomp.json` (the full
/// accompaniment) or is the separation of such a take.
#[tauri::command]
async fn accomp_results(state: State<'_, AppState>, mix: studio::mix::Mix) -> Result<Vec<(Vec<usize>, studio::accomp::AccompMeasures)>, EngineError> {
    let lib = state.library()?;
    let report = |take: &Value| -> Option<(String, studio::accomp::AccompMeasures)> {
        let v = studio::json::read_json(&Path::new(take["dir"].as_str()?).join(studio::accomp::REPORT_FILE)).ok()??;
        Some((take["id"].as_str()?.to_string(), serde_json::from_value(v).ok()?))
    };
    let mut out: Vec<(String, Vec<usize>, studio::accomp::AccompMeasures)> = vec![];
    for (ti, t) in mix.tracks.iter().enumerate() {
        let Some(take) = t.clips.first().and_then(|c| lib.get(&c.take)) else { continue };
        let found = report(&take).or_else(|| {
            let made = (take["spec"]["task"]["type"] == "stems").then(|| take["spec"]["task"]["source"]["take"].as_str()).flatten()?;
            report(&lib.get(made)?)
        });
        let Some((id, m)) = found else { continue };
        match out.iter_mut().find(|(x, ..)| *x == id) {
            Some((_, tracks, _)) => tracks.push(ti),
            None => out.push((id, vec![ti], m)),
        }
    }
    Ok(out.into_iter().map(|(_, t, m)| (t, m)).collect())
}

/// Measurements of the added instruments placed in a mix: (track index, measures).
#[tauri::command]
async fn addtrack_results(state: State<'_, AppState>, mix: studio::mix::Mix) -> Result<Vec<(usize, studio::addtrack::AddMeasures)>, EngineError> {
    let lib = state.library()?;
    Ok(mix
        .tracks
        .iter()
        .enumerate()
        .filter_map(|(ti, t)| {
            let take = lib.get(&t.clips.first()?.take)?;
            let path = Path::new(take["dir"].as_str()?).join(studio::addtrack::REPORT_FILE);
            let v = studio::json::read_json(&path).ok()??;
            Some((ti, serde_json::from_value(v).ok()?))
        })
        .collect())
}

/// Measurements of the AI performances placed in a mix: (track index, measures).
#[tauri::command]
async fn perform_results(state: State<'_, AppState>, mix: studio::mix::Mix) -> Result<Vec<(usize, studio::perform::Measures)>, EngineError> {
    let lib = state.library()?;
    Ok(mix
        .tracks
        .iter()
        .enumerate()
        .filter_map(|(ti, t)| {
            let take = lib.get(&t.clips.first()?.take)?;
            let path = Path::new(take["dir"].as_str()?).join(studio::perform::REPORT_FILE);
            let v = studio::json::read_json(&path).ok()??;
            Some((ti, serde_json::from_value(v).ok()?))
        })
        .collect())
}

#[tauri::command]
fn queue_status(state: State<AppState>) -> QueueView {
    state.queue.view()
}

#[tauri::command]
async fn cancel_job(state: State<'_, AppState>, id: String) -> Result<bool, ()> {
    Ok(state.queue.cancel(&id))
}

#[tauri::command]
async fn restart_engine(state: State<'_, AppState>) -> Result<(), EngineError> {
    let (launch, _) = launch_for(&state.settings(), &state.worker_script)?;
    state.engine.restart(&launch)
}

#[tauri::command]
async fn list_takes(state: State<'_, AppState>) -> Result<Vec<Value>, EngineError> {
    Ok(state.library()?.list())
}

#[tauri::command]
async fn get_take(state: State<'_, AppState>, id: String) -> Result<Option<Value>, EngineError> {
    Ok(state.library()?.get(&id))
}

#[tauri::command]
async fn annotate_take(state: State<'_, AppState>, id: String, fields: serde_json::Map<String, Value>) -> Result<Value, EngineError> {
    state.library()?.annotate(&id, &fields).map_err(err)
}

/// Post-process and export one variant of a take (loudness, loop, fades... from its workflow).
#[tauri::command]
async fn finalize_take(state: State<'_, AppState>, id: String, input: studio::post::ops::FinalizeInput) -> Result<Value, EngineError> {
    let (studio, ws, lib) = (state.studio.clone(), state.ws(), state.library()?);
    tauri::async_runtime::spawn_blocking(move || studio.finalize(&ws, &lib, &id, &input))
        .await
        .map_err(|e| err(e.to_string()))?
        .map_err(|e| EngineError::new("finalize", e, ""))
}

/// Path of one variant's audio file inside its take folder.
fn variant_path(take: &Value, variant: i64) -> Result<PathBuf, EngineError> {
    let dir = take["dir"].as_str().ok_or_else(|| err("take has no folder".into()))?;
    let v = take["variants"].as_array().into_iter().flatten().find(|v| v["index"].as_i64() == Some(variant));
    let file = v.and_then(|v| v["file"].as_str()).ok_or_else(|| err(format!("take has no variant {variant}")))?;
    Ok(Path::new(dir).join(file))
}

/// Open one variant for editing: its saved edit list, waveform and a playable preview.
#[tauri::command]
async fn edit_open(state: State<'_, AppState>, id: String, variant: i64) -> Result<studio::edit::View, EngineError> {
    let take = state.library()?.get(&id).ok_or_else(|| err(format!("unknown take '{id}'")))?;
    let ops = studio::edit::load_ops(Path::new(take["dir"].as_str().unwrap_or("")), variant);
    edit_view(&state, &take, &id, variant, ops, false).await
}

/// Render an edit list (and save it with the take) after any change, undo or redo.
#[tauri::command]
async fn edit_render(state: State<'_, AppState>, id: String, variant: i64, ops: Vec<studio::edit::EditOp>) -> Result<studio::edit::View, EngineError> {
    let take = state.library()?.get(&id).ok_or_else(|| err(format!("unknown take '{id}'")))?;
    edit_view(&state, &take, &id, variant, ops, true).await
}

/// Tempo, beat grid and key of one variant as edited (milestone E5), with the given edit list
/// or, when none is given, its saved one. Runs beside the editor's
/// render so opening a take is not slowed down.
#[tauri::command]
async fn music_analyze(state: State<'_, AppState>, id: String, variant: i64, ops: Option<Vec<studio::edit::EditOp>>) -> Result<studio::post::musical::Musical, EngineError> {
    let take = state.library()?.get(&id).ok_or_else(|| err(format!("unknown take '{id}'")))?;
    let src = variant_path(&take, variant)?;
    // no list given (the mixer, E6b): the variant's saved edits, as its clips play it
    let ops = ops.unwrap_or_else(|| studio::edit::load_ops(Path::new(take["dir"].as_str().unwrap_or("")), variant));
    let cache = state.edit_cache.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let audio = cache.decode(&src)?;
        let edited = if ops.is_empty() { None } else { Some(studio::edit::render(&audio, &ops)?) };
        Ok::<_, String>(studio::post::musical::analyze(edited.as_ref().unwrap_or(&audio)))
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(|e| EngineError::new("analyze", e, ""))
}

/// Spectrogram of a preview the editor is playing (milestone E6a). Only files in the preview
/// folder are read, so the page cannot ask for arbitrary paths.
#[tauri::command]
async fn spectrogram(state: State<'_, AppState>, path: String, cols: usize) -> Result<studio::post::spectrogram::Spectrogram, EngineError> {
    let dir = state.preview_dir.canonicalize().map_err(|e| err(format!("no preview folder: {e}")))?;
    let file = PathBuf::from(&path).canonicalize().map_err(|e| err(format!("cannot open {path}: {e}")))?;
    if !file.starts_with(&dir) {
        return Err(err(format!("{path} is not a preview file")));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let audio = studio::post::audio::decode(&file)?;
        Ok::<_, String>(studio::post::spectrogram::spectrogram(&audio, cols))
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(|e| EngineError::new("spectrogram", e, ""))
}

async fn edit_view(state: &State<'_, AppState>, take: &Value, id: &str, variant: i64, ops: Vec<studio::edit::EditOp>, save: bool) -> Result<studio::edit::View, EngineError> {
    let src = variant_path(take, variant)?;
    let dir = PathBuf::from(take["dir"].as_str().unwrap_or(""));
    let rev = state.edit_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let (cache, preview_dir) = (state.edit_cache.clone(), state.preview_dir.clone());
    let key = format!("{}-v{variant}", id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>());
    tauri::async_runtime::spawn_blocking(move || {
        let audio = cache.decode(&src)?;
        if save {
            studio::edit::save_ops(&dir, variant, &ops)?;
        }
        studio::edit::make_view(&audio, &ops, &preview_dir, &key, rev)
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(|e| EngineError::new("edit", e, ""))
}

/// One-click master (E2): master the edited variant with a loudness preset and style, measure
/// before and after, suggest fixes and write a preview to play.
#[tauri::command]
async fn master_preview(state: State<'_, AppState>, id: String, input: studio::master::MasterInput) -> Result<studio::master::MasterView, EngineError> {
    let take = state.library()?.get(&id).ok_or_else(|| err(format!("unknown take '{id}'")))?;
    let src = variant_path(&take, input.variant)?;
    let rev = state.edit_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let (cache, preview_dir, studio, ws) = (state.edit_cache.clone(), state.preview_dir.clone(), state.studio.clone(), state.ws());
    let key = format!("{}-m{}", id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect::<String>(), input.variant);
    tauri::async_runtime::spawn_blocking(move || {
        let (cfg, _) = studio.config(&ws)?;
        let workflows = studio.catalog(&ws).workflows;
        let audio = cache.decode(&src)?;
        studio::master::master_view(&audio, &take, &cfg, &workflows, &input, (&preview_dir, &key, rev))
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(|e| EngineError::new("master", e, ""))
}

/// Load (or reuse) the edited variants a mix plays (call off the async runtime: it decodes).
/// What rendering a mix needs besides the mix: the library, decoded clips, rendered MIDI, banks.
struct MixDeps {
    lib: Library,
    cache: Arc<studio::mix::SourceCache>,
    midi: Arc<studio::midi::RenderCache>,
    soundfonts: Arc<studio::soundfont::SoundFonts>,
    ws: PathBuf,
}

impl MixDeps {
    fn of(state: &State<'_, AppState>) -> Result<Self, EngineError> {
        Ok(Self { lib: state.library()?, cache: state.mix_cache.clone(), midi: state.midi_cache.clone(), soundfonts: state.soundfonts.clone(), ws: state.ws() })
    }

    fn sources(&self, mix: &studio::mix::Mix) -> Result<studio::mix::Sources, String> {
        let mut srcs = studio::mix::load_sources(mix, &self.cache, |take, variant| {
            let t = self.lib.get(take)?;
            Some((variant_path(&t, variant).ok()?, PathBuf::from(t["dir"].as_str()?)))
        })?;
        studio::mix::add_midi(mix, &mut srcs, &self.midi, |name| self.soundfonts.get(&self.ws, name))?;
        Ok(srcs)
    }
}

/// Saved mixes (E3), newest first.
#[tauri::command]
async fn mix_list(state: State<'_, AppState>) -> Result<Vec<Value>, EngineError> {
    Ok(studio::mix::list(&state.ws()))
}

#[tauri::command]
async fn mix_get(state: State<'_, AppState>, id: String) -> Result<studio::mix::Mix, EngineError> {
    studio::mix::load(&state.ws(), &id).map_err(|e| EngineError::new("mix", e, ""))
}

/// Save a mix; a mix without an id gets one.
#[tauri::command]
async fn mix_save(state: State<'_, AppState>, mix: studio::mix::Mix) -> Result<studio::mix::Mix, EngineError> {
    studio::mix::save(&state.ws(), &mix).map_err(|e| EngineError::new("mix", e, ""))
}

#[tauri::command]
async fn mix_delete(state: State<'_, AppState>, id: String) -> Result<bool, EngineError> {
    studio::mix::delete(&state.ws(), &id).map_err(|e| EngineError::new("mix", e, ""))
}

// ---- saved versions (E5) -------------------------------------------------------------------

fn verr(e: String) -> EngineError {
    EngineError::new("versions", e, "")
}

#[tauri::command]
async fn mix_versions(state: State<'_, AppState>, id: String) -> Result<Vec<studio::versions::VersionInfo>, EngineError> {
    Ok(studio::versions::list(&studio::mix::versions_dir(&state.ws(), &id).map_err(verr)?))
}

/// Save the mix and keep a copy of it as a version.
#[tauri::command]
async fn mix_save_version(state: State<'_, AppState>, mix: studio::mix::Mix, label: String, auto: Option<bool>) -> Result<studio::versions::VersionInfo, EngineError> {
    let ws = state.ws();
    let mix = studio::mix::save(&ws, &mix).map_err(verr)?;
    let dir = studio::mix::versions_dir(&ws, &mix.id).map_err(verr)?;
    studio::versions::save(&dir, &label, auto.unwrap_or(false), studio::mix::summary(&mix), json!(mix)).map_err(verr)
}

/// A saved version of a mix, with the mix's current id (the app applies it as a normal change).
#[tauri::command]
async fn mix_version(state: State<'_, AppState>, id: String, n: u64) -> Result<studio::mix::Mix, EngineError> {
    let v = studio::versions::payload(&studio::mix::versions_dir(&state.ws(), &id).map_err(verr)?, n).map_err(verr)?;
    let mut m: studio::mix::Mix = serde_json::from_value(v).map_err(|e| verr(format!("version {n} is unreadable: {e}")))?;
    m.id = id;
    Ok(m)
}

#[tauri::command]
async fn mix_delete_version(state: State<'_, AppState>, id: String, n: u64) -> Result<bool, EngineError> {
    studio::versions::delete(&studio::mix::versions_dir(&state.ws(), &id).map_err(verr)?, n).map_err(verr)
}

fn take_dir(state: &State<'_, AppState>, id: &str) -> Result<PathBuf, EngineError> {
    let take = state.library()?.get(id).ok_or_else(|| err(format!("unknown take '{id}'")))?;
    Ok(PathBuf::from(take["dir"].as_str().unwrap_or("")))
}

#[tauri::command]
async fn edit_versions(state: State<'_, AppState>, id: String, variant: i64) -> Result<Vec<studio::versions::VersionInfo>, EngineError> {
    Ok(studio::versions::list(&studio::edit::versions_dir(&take_dir(&state, &id)?, variant)))
}

#[tauri::command]
async fn edit_save_version(state: State<'_, AppState>, id: String, variant: i64, ops: Vec<studio::edit::EditOp>, label: String, auto: Option<bool>) -> Result<studio::versions::VersionInfo, EngineError> {
    studio::edit::validate(&ops).map_err(verr)?;
    let dir = studio::edit::versions_dir(&take_dir(&state, &id)?, variant);
    studio::versions::save(&dir, &label, auto.unwrap_or(false), json!({"edits": ops.len()}), json!({"ops": ops})).map_err(verr)
}

#[tauri::command]
async fn edit_version(state: State<'_, AppState>, id: String, variant: i64, n: u64) -> Result<Vec<studio::edit::EditOp>, EngineError> {
    let v = studio::versions::payload(&studio::edit::versions_dir(&take_dir(&state, &id)?, variant), n).map_err(verr)?;
    serde_json::from_value(v["ops"].clone()).map_err(|e| verr(format!("version {n} is unreadable: {e}")))
}

#[tauri::command]
async fn edit_delete_version(state: State<'_, AppState>, id: String, variant: i64, n: u64) -> Result<bool, EngineError> {
    studio::versions::delete(&studio::edit::versions_dir(&take_dir(&state, &id)?, variant), n).map_err(verr)
}

// ---- stem separation (E5) ------------------------------------------------------------------

fn stems_site(state: &AppState) -> PathBuf {
    studio::stems::site_dir(&state.setup_layout.root)
}

/// ACE-Step's Python as one executable (the add-on is built for it and runs with it).
fn ace_python(state: &AppState) -> Result<Vec<String>, EngineError> {
    let s = state.settings();
    let (_, ace_dir) = launch_for(&s, &state.worker_script)?;
    engine::python::find_ace_python(&ace_dir).ok_or_else(|| EngineError::new("no_python", "cannot find ACE-Step's Python", ""))
}

#[tauri::command]
fn stems_status(state: State<AppState>) -> studio::stems::Status {
    state.stems.status(&stems_site(&state))
}

/// Install the demucs add-on (about 80 MB) next to the engine, built for ACE-Step's Python.
#[tauri::command]
async fn stems_install(state: State<'_, AppState>) -> Result<(), EngineError> {
    let py = ace_python(&state)?;
    if py.len() != 1 {
        return Err(EngineError::new("no_python", "ACE-Step has no Python environment yet (.venv); generate once, then install", ""));
    }
    let uv = uv_path(&state)?;
    state.stems.install(uv, PathBuf::from(&py[0]), stems_site(&state)).map_err(|e| EngineError::new("stems", e, ""))
}

/// Separate a variant (with its edits) into drums, bass, other and vocals as a new take.
#[tauri::command]
async fn stems_start(state: State<'_, AppState>, input: studio::stems::StemsInput) -> Result<(), EngineError> {
    let python = ace_python(&state)?;
    let take = state.library()?.get(&input.id).ok_or_else(|| err(format!("unknown take '{}'", input.id)))?;
    let path = variant_path(&take, input.variant)?;
    let ws = state.ws();
    let (cfg, _) = state.studio.config(&ws).map_err(err)?;
    let cache = state.edit_cache.clone();
    let ops = input.ops.clone();
    let source = tauri::async_runtime::spawn_blocking(move || studio::stems::edited_source(&cache, &path, &ops))
        .await
        .map_err(|e| err(e.to_string()))?
        .map_err(|e| EngineError::new("stems", e, ""))?;
    let mut input = input;
    // a generation holds the GPU: separate on the CPU meanwhile rather than compete for VRAM
    if input.device.as_deref().unwrap_or("auto") == "auto" && state.queue.view().current.is_some() {
        input.device = Some("cpu".into());
    }
    let job = studio::stems::Job {
        python,
        script: state.worker_script.with_file_name("stems_worker.py"),
        site: stems_site(&state),
        out_root: studio::pipeline::output_root(&cfg, &ws),
        ws,
        take,
        source,
        input,
    };
    state.stems.start(job).map_err(|e| EngineError::new("stems", e, ""))
}

#[tauri::command]
fn stems_cancel(state: State<AppState>) {
    state.stems.cancel();
}

// ---- finer stem separation (E6g) and AI extract (G4) ----------------------------------------

fn finesep_models_dir(state: &AppState) -> PathBuf {
    studio::finesep::models_dir(&state.setup_layout.root)
}

fn finesep_fail(e: impl Into<String>) -> EngineError {
    EngineError::new("finesep", e.into(), "")
}

/// Models, rows and what is ready: checkpoints on disk, the E5 add-on (every worker model needs
/// its demucs / julius), the base model (extract); plus the download and the current run.
#[tauri::command]
fn finesep_catalog(state: State<AppState>) -> Value {
    use studio::finesep::{self, Arch};
    let root = finesep_models_dir(&state);
    let stems_ok = studio::stems::installed(&stems_site(&state));
    let base_ok = checkpoints(&state).map(|c| studio::basemodel::installed(&c)).unwrap_or(false);
    let models: Vec<Value> = finesep::MODELS
        .iter()
        .map(|m| {
            let files = m.download.is_none() || finesep::has_files(&root, m.id);
            let ready = match m.arch {
                Arch::Extract => base_ok,
                _ => stems_ok && files,
            };
            let source = studio::json::read_json(&root.join(m.id).join("source.json")).ok().flatten();
            json!({"model": m, "files": files, "ready": ready, "source": source,
                   "folder": root.join(m.id).to_string_lossy()})
        })
        .collect();
    json!({"rows": finesep::ROWS, "models": models, "stems_installed": stems_ok, "base_installed": base_ok,
           "download": state.finesep_dl.status(), "status": state.finesep.status(), "waiting": state.finesep.waiting(),
           "gate_db": finesep::GATE_DB, "overlap_r": finesep::OVERLAP_R})
}

/// Download a model's checkpoint and config (resumable; the URLs may be replaced).
#[tauri::command]
fn finesep_download(state: State<AppState>, id: String, ckpt_url: Option<String>, config_url: Option<String>) -> Result<(), EngineError> {
    let (dl, root) = (state.finesep_dl.clone(), finesep_models_dir(&state));
    if dl.status().model.is_some() {
        return Err(finesep_fail("another model is downloading"));
    }
    std::thread::spawn(move || {
        let _ = dl.install(&root, &id, ckpt_url, config_url, &|url, dest, cancel, progress| setup::download::download(url, dest, cancel, progress));
    });
    Ok(())
}

#[tauri::command]
fn finesep_download_cancel(state: State<AppState>) {
    state.finesep_dl.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Use a checkpoint and yaml config the person already has.
#[tauri::command]
async fn finesep_import(state: State<'_, AppState>, id: String, ckpt: String, config: String) -> Result<(), EngineError> {
    let root = finesep_models_dir(&state);
    tauri::async_runtime::spawn_blocking(move || studio::finesep::import_files(&root, &id, Path::new(&ckpt), Path::new(&config)))
        .await
        .map_err(|e| err(e.to_string()))?
        .map_err(finesep_fail)
}

#[tauri::command]
fn finesep_sessions(state: State<AppState>, take: String) -> Vec<studio::finesep::Session> {
    studio::finesep::list(&state.ws(), &take)
}

/// A new session from a variant with its edits (the mix every run and measurement refers to).
#[tauri::command]
async fn finesep_create(state: State<'_, AppState>, input: studio::stems::StemsInput) -> Result<studio::finesep::Session, EngineError> {
    let take = state.library()?.get(&input.id).ok_or_else(|| err(format!("unknown take '{}'", input.id)))?;
    let path = variant_path(&take, input.variant)?;
    let (cache, ws) = (state.edit_cache.clone(), state.ws());
    let source = json!({"take": input.id, "variant": input.variant, "title": take["title"], "edits": input.ops.len()});
    tauri::async_runtime::spawn_blocking(move || {
        let mix = studio::stems::edited_source(&cache, &path, &input.ops)?;
        studio::finesep::create(&ws, &mix, source)
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(finesep_fail)
}

/// The session, with finished extract runs (G4, through the generation queue) imported.
#[tauri::command]
async fn finesep_open(state: State<'_, AppState>, session: String) -> Result<studio::finesep::Session, EngineError> {
    use studio::finesep::{self, RunState};
    use studio::queue::QStatus;
    let dir = finesep::session_dir(&state.ws(), &session).map_err(finesep_fail)?;
    let (view, lib, lock) = (state.queue.view(), state.library()?, state.finesep.lock.clone());
    tauri::async_runtime::spawn_blocking(move || -> Result<finesep::Session, String> {
        let s = finesep::load(&dir)?;
        for run in s.runs.iter().filter(|r| r.job.is_some() && matches!(r.state, RunState::Queued | RunState::Running)) {
            let job = run.job.as_deref().unwrap_or("");
            // (state, error, made take)
            let (state, error, made) = match view.jobs.iter().find(|j| j.id == job) {
                Some(j) => match (&j.status, &j.take_id) {
                    (QStatus::Queued, _) => (RunState::Queued, None, None),
                    (QStatus::Running, _) => (RunState::Running, None, None),
                    (QStatus::Done, Some(t)) => (RunState::Done, None, Some(t.clone())),
                    (QStatus::Cancelled, _) => (RunState::Cancelled, None, None),
                    _ => (RunState::Failed, Some(j.error.as_ref().map_or("failed".into(), |e| e.message.clone())), None),
                },
                None => match lib.list().iter().filter_map(|t| t["id"].as_str()).find(|id| lib.get(id).is_some_and(|m| m["job"] == job)) {
                    Some(t) => (RunState::Done, None, Some(t.to_string())),
                    None => (RunState::Failed, Some("the job is gone (the app was restarted before it finished)".into()), None),
                },
            };
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            let outcome = match made {
                Some(t) => (|| -> Result<(), String> {
                    let take = lib.get(&t).ok_or_else(|| format!("unknown take '{t}'"))?;
                    let v = take["variants"].as_array().and_then(|v| v.first()).and_then(|v| v["index"].as_i64()).ok_or("the extract made no audio")?;
                    let path = variant_path(&take, v).map_err(|e| e.message)?;
                    finesep::settle_extract(&dir, &run.id, &studio::post::audio::decode(&path)?)
                })(),
                None => Ok(()),
            };
            let mut cur = finesep::load(&dir)?;
            if let Some(r) = cur.run_mut(&run.id)
                && r.state != RunState::Done
            {
                match outcome {
                    Err(e) => (r.state, r.error) = (RunState::Failed, Some(e)),
                    Ok(()) => (r.state, r.error) = (state, error),
                }
                finesep::save(&dir, &cur)?;
            }
        }
        finesep::load(&dir)
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(finesep_fail)
}

/// Add a run to a session: a worker run (queued behind the other runs), or an extract (G4) in
/// the generation queue. A silent input stem is recorded as skipped.
#[tauri::command]
async fn finesep_run(
    state: State<'_, AppState>,
    session: String,
    model: String,
    input: Option<studio::finesep::CellRef>,
    device: Option<String>,
) -> Result<studio::finesep::Session, EngineError> {
    use studio::finesep::{self, Arch, Plan};
    let dir = finesep::session_dir(&state.ws(), &session).map_err(finesep_fail)?;
    let m = finesep::find_model(&model).ok_or_else(|| finesep_fail(format!("unknown model '{model}'")))?;
    let device = device.unwrap_or_else(|| "auto".into());
    if !["auto", "cuda", "cpu"].contains(&device.as_str()) {
        return Err(finesep_fail(format!("unknown device '{device}'")));
    }
    let root = finesep_models_dir(&state);
    if m.arch == Arch::Extract {
        if !studio::basemodel::installed(&checkpoints(&state)?) {
            return Err(finesep_fail("AI extract needs the base model: download it first (about 4.8 GB, 加一條樂器 → lego)"));
        }
    } else {
        if !studio::stems::installed(&stems_site(&state)) {
            return Err(finesep_fail("install stem separation first (editor → 分軌): the finer separation uses its demucs and resampler"));
        }
        if m.download.is_some() && !finesep::has_files(&root, m.id) {
            return Err(finesep_fail(format!("{} has no checkpoint yet: download it or choose your own files", m.label)));
        }
    }
    let lock = state.finesep.lock.clone();
    let planned = {
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = finesep::load(&dir).map_err(finesep_fail)?;
        let plan = finesep::plan_run(&s, &model, input).map_err(finesep_fail)?;
        let (Plan::Run(run) | Plan::Skip(run)) = plan.clone();
        s.runs.push(run.clone());
        finesep::save(&dir, &s).map_err(finesep_fail)?;
        matches!(plan, Plan::Run(_)).then_some((run, s))
    };
    let Some((run, s)) = planned else { return finesep::load(&dir).map_err(finesep_fail) };
    let fail_run = |e: String| {
        let _g = lock.lock().unwrap_or_else(|p| p.into_inner());
        if let Ok(mut s) = finesep::load(&dir)
            && let Some(r) = s.run_mut(&run.id)
        {
            (r.state, r.error) = (finesep::RunState::Failed, Some(e.clone()));
            let _ = finesep::save(&dir, &s);
        }
        finesep_fail(e)
    };
    if let Some(class) = finesep::extract_class(m) {
        let cache_dir = state.ws().join("cache").join("ai-src");
        let (d2, inp) = (dir.clone(), run.input.clone());
        let title = s.source["title"].as_str().unwrap_or("track").to_string();
        let source = json!({"finesep": s.id, "run": run.id, "input": run.input, "take": s.source["take"], "variant": s.source["variant"], "title": title});
        let name = format!("{}-{}-extract", s.id, run.id);
        let spec = tauri::async_runtime::spawn_blocking(move || -> Result<Value, String> {
            let a = finesep::input_audio(&d2, inp.as_ref())?;
            let file = studio::aiedit::write_source(&a, &cache_dir, &name)?;
            finesep::extract_spec(class, &title, source, a.seconds(), &file)
        })
        .await
        .map_err(|e| err(e.to_string()))?
        .map_err(&fail_run)?;
        let job = state.queue.submit(spec).map_err(|e| fail_run(e.message))?;
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = finesep::load(&dir).map_err(finesep_fail)?;
        if let Some(r) = s.run_mut(&run.id) {
            r.job = Some(job);
        }
        finesep::save(&dir, &s).map_err(finesep_fail)?;
        return Ok(s);
    }
    let python = ace_python(&state).map_err(|e| fail_run(e.message))?;
    // a generation holds the GPU: separate on the CPU meanwhile (E5 rule)
    let device = if device == "auto" && state.queue.view().current.is_some() { "cpu".to_string() } else { device };
    let files = m.download.map(|_| finesep::model_files(&root, m.id));
    state.finesep.enqueue(finesep::Job {
        python,
        script: state.worker_script.with_file_name("finesep_worker.py"),
        site: stems_site(&state),
        dir: dir.clone(),
        run: run.id.clone(),
        model: m,
        files,
        device,
    });
    finesep::load(&dir).map_err(finesep_fail)
}

#[tauri::command]
fn finesep_cancel(state: State<AppState>) {
    state.finesep.cancel();
}

/// What to listen to in the grid.
#[derive(serde::Deserialize)]
struct FinePreview {
    /// mix | cell (the stem alone) | without (the mix with the stem taken out)
    kind: String,
    #[serde(default)]
    cell: Option<studio::finesep::CellRef>,
}

/// Write a preview WAV for the grid and return its path (played through the asset protocol).
#[tauri::command]
async fn finesep_preview(state: State<'_, AppState>, session: String, what: FinePreview) -> Result<String, EngineError> {
    use studio::finesep;
    let dir = finesep::session_dir(&state.ws(), &session).map_err(finesep_fail)?;
    let preview_dir = state.preview_dir.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<String, String> {
        let mix = finesep::mix_of(&dir)?;
        let (audio, tag) = match (what.kind.as_str(), &what.cell) {
            ("mix", _) => (mix, "mix".to_string()),
            ("cell", Some(c)) => (studio::post::audio::decode(&finesep::cell_path(&dir, &c.run, &c.row))?, format!("{}-{}", c.run, c.row)),
            ("without", Some(c)) => (finesep::minus(&mix, &studio::post::audio::decode(&finesep::cell_path(&dir, &c.run, &c.row))?), format!("{}-{}-without", c.run, c.row)),
            _ => return Err("unknown preview".into()),
        };
        std::fs::create_dir_all(&preview_dir).map_err(|e| e.to_string())?;
        let path = preview_dir.join(format!("finesep-{session}-{tag}.wav"));
        studio::post::audio::encode(&audio, &path, "wav", &Default::default())?;
        Ok(path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(finesep_fail)
}

/// Measure a set of picks without writing a take (and remember them in the session).
#[tauri::command]
async fn finesep_report(state: State<'_, AppState>, session: String, picks: Vec<studio::finesep::Pick>) -> Result<studio::finesep::Report, EngineError> {
    use studio::finesep;
    let dir = finesep::session_dir(&state.ws(), &session).map_err(finesep_fail)?;
    let lock = state.finesep.lock.clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<finesep::Report, String> {
        let s = finesep::load(&dir)?;
        finesep::check_picks(&s, &picks)?;
        let mix = finesep::mix_of(&dir)?;
        let (parts, residual) = finesep::compose(&mix, finesep::load_picks(&dir, &picks)?);
        let rep = finesep::report(&mix, &picks, &parts, &residual);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = finesep::load(&dir)?;
        s.picks = picks;
        finesep::save(&dir, &s)?;
        Ok(rep)
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(finesep_fail)
}

/// Write the picks and the residual as a new take (variants add up to the mix).
#[tauri::command]
async fn finesep_make(state: State<'_, AppState>, session: String, picks: Vec<studio::finesep::Pick>) -> Result<Value, EngineError> {
    use studio::finesep;
    let dir = finesep::session_dir(&state.ws(), &session).map_err(finesep_fail)?;
    let (out_root, lock) = (state.library()?.out_root, state.finesep.lock.clone());
    tauri::async_runtime::spawn_blocking(move || -> Result<Value, String> {
        let s = finesep::load(&dir)?;
        let (id, rep) = finesep::make_take(&dir, &out_root, &s, &picks)?;
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut s = finesep::load(&dir)?;
        s.picks = picks;
        s.made.push(id.clone());
        finesep::save(&dir, &s)?;
        Ok(json!({"take_id": id, "report": rep}))
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(finesep_fail)
}

/// Move a session (its runs' stems) to the trash; takes made from it stay.
#[tauri::command]
fn finesep_delete(state: State<AppState>, session: String) -> Result<(), EngineError> {
    let ws = state.ws();
    let dir = studio::finesep::session_dir(&ws, &session).map_err(finesep_fail)?;
    let busy = state.finesep.status();
    if busy.source.as_deref() == Some(session.as_str()) && busy.state == studio::addon::State::Running {
        return Err(finesep_fail("a run of this session is in progress: cancel it first"));
    }
    studio::pipeline::move_to_trash(&ws, &dir).map(|_| ()).map_err(|e| finesep_fail(e.to_string()))
}

// ---- audio to MIDI (E7) --------------------------------------------------------------------

fn transcribe_site(state: &AppState) -> PathBuf {
    studio::transcribe::site_dir(&state.setup_layout.root)
}

fn uv_path(state: &AppState) -> Result<PathBuf, EngineError> {
    let bundled = state.setup_layout.uv_dir().join(if cfg!(windows) { "uv.exe" } else { "uv" });
    if bundled.is_file() { Some(bundled) } else { engine::python::find_on_path("uv") }
        .ok_or_else(|| EngineError::new("uv_missing", "uv was not found", "install uv (https://docs.astral.sh/uv/) and put it on PATH"))
}

#[tauri::command]
fn transcribe_status(state: State<AppState>) -> studio::transcribe::Status {
    state.transcriber.status(&transcribe_site(&state))
}

/// Install the transcription add-on next to the engine, built for ACE-Step's Python.
#[tauri::command]
async fn transcribe_install(state: State<'_, AppState>) -> Result<(), EngineError> {
    let py = ace_python(&state)?;
    if py.len() != 1 {
        return Err(EngineError::new("no_python", "ACE-Step has no Python environment yet (.venv); generate once, then install", ""));
    }
    let uv = uv_path(&state)?;
    state.transcriber.install(uv, PathBuf::from(&py[0]), transcribe_site(&state)).map_err(|e| EngineError::new("transcribe", e, ""))
}

/// Transcribe the stems of a stem-separation take into MIDI tracks of a new mix.
#[tauri::command]
async fn transcribe_start(state: State<'_, AppState>, input: studio::transcribe::TranscribeInput) -> Result<(), EngineError> {
    let python = ace_python(&state)?;
    let take = state.library()?.get(&input.id).ok_or_else(|| err(format!("unknown take '{}'", input.id)))?;
    let dir = PathBuf::from(take["dir"].as_str().unwrap_or(""));
    // the tempo comes from what was separated (the stems add up to it); older takes: the first stem
    let src = Some(dir.join("source.wav")).filter(|p| p.is_file()).or_else(|| studio::transcribe::take_stems(&take).first().map(|s| s.2.clone()));
    let src = src.ok_or_else(|| EngineError::new("transcribe", "this take is not a stem separation: separate it into stems first", ""))?;
    let cache = state.edit_cache.clone();
    let source = tauri::async_runtime::spawn_blocking(move || cache.decode(&src))
        .await
        .map_err(|e| err(e.to_string()))?
        .map_err(|e| EngineError::new("transcribe", e, ""))?;
    let mut input = input;
    if input.device.as_deref().unwrap_or("auto") == "auto" && state.queue.view().current.is_some() {
        input.device = Some("cpu".into());
    }
    let job = studio::transcribe::Job {
        python,
        script: state.worker_script.with_file_name("transcribe_worker.py"),
        site: transcribe_site(&state),
        ws: state.ws(),
        take,
        source,
        input,
    };
    state.transcriber.start(job).map_err(|e| EngineError::new("transcribe", e, ""))
}

/// The last transcription of a take (what it measured), if it has one.
#[tauri::command]
async fn transcribe_last(state: State<'_, AppState>, id: String) -> Result<Option<Value>, EngineError> {
    let take = state.library()?.get(&id).ok_or_else(|| err(format!("unknown take '{id}'")))?;
    Ok(studio::transcribe::last_run(&take).map(|(_, summary)| summary))
}

/// Tidy the last transcription's notes again (snap to a grid…) into a new mix, without the models;
/// `picks` chooses which transcriber's result each stem uses (E7d), else the last picks are kept.
#[tauri::command]
async fn transcribe_rebuild(state: State<'_, AppState>, id: String, tidy: studio::transcribe::Tidy, picks: Option<std::collections::BTreeMap<String, String>>) -> Result<Value, EngineError> {
    let take = state.library()?.get(&id).ok_or_else(|| err(format!("unknown take '{id}'")))?;
    let (mut run, _) = studio::transcribe::last_run(&take).ok_or_else(|| EngineError::new("transcribe", "this take has not been transcribed yet", ""))?;
    if let Some(p) = picks {
        run.picks.extend(p);
    }
    let ws = state.ws();
    tauri::async_runtime::spawn_blocking(move || studio::transcribe::assemble(&ws, &take, &run, &tidy))
        .await
        .map_err(|e| err(e.to_string()))?
        .map(|(_, summary)| summary)
        .map_err(|e| EngineError::new("transcribe", e, ""))
}

/// What transcription does with each kind of stem (E7d): transcribers (default first), GM program
/// or drum key, and whether it is transcribed by default.
#[tauri::command]
fn transcribe_kinds() -> Vec<Value> {
    studio::stemkind::KINDS
        .iter()
        .map(|k| {
            let mut v = serde_json::to_value(k).unwrap_or(Value::Null);
            v["transcribers"] = serde_json::json!(studio::stemkind::transcribers(k));
            v
        })
        .collect()
}

#[tauri::command]
fn transcribe_cancel(state: State<AppState>) {
    state.transcriber.cancel();
}

/// Save the mix, render it (master included), measure it and write a preview to play.
#[tauri::command]
async fn mix_render(state: State<'_, AppState>, mix: studio::mix::Mix, click: Option<bool>) -> Result<studio::mix::MixView, EngineError> {
    let ws = state.ws();
    let mix = studio::mix::save(&ws, &mix).map_err(|e| EngineError::new("mix", e, ""))?;
    let rev = state.edit_rev.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let (studio, preview_dir, deps) = (state.studio.clone(), state.preview_dir.clone(), MixDeps::of(&state)?);
    tauri::async_runtime::spawn_blocking(move || {
        let (cfg, _) = studio.config(&ws)?;
        let srcs = deps.sources(&mix)?;
        studio::mix::mix_view(&mix, &srcs, &cfg, (&preview_dir, &format!("{}-mix", mix.id), rev), click.unwrap_or(false))
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(|e| EngineError::new("mix", e, ""))
}

/// H4: measure every audible track, band overlaps and the export (master and QC) of the mix, with
/// suggested edits; `follow` asks for the value of one suggestion's target. Saves nothing.
#[tauri::command]
async fn mix_measure(state: State<'_, AppState>, mix: studio::mix::Mix, follow: Option<studio::mixhints::Target>) -> Result<studio::mixhints::MixMeasure, EngineError> {
    let ws = state.ws();
    let (studio, deps) = (state.studio.clone(), MixDeps::of(&state)?);
    tauri::async_runtime::spawn_blocking(move || {
        let (cfg, _) = studio.config(&ws)?;
        let srcs = deps.sources(&mix)?;
        studio::mixhints::measure(&mix, &srcs, &cfg, follow.as_ref())
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(|e| EngineError::new("mix", e, ""))
}

/// Write the mix (and optionally one stem per audible track) into `<workspace>/mixes/<id>/`.
#[tauri::command]
async fn mix_export(state: State<'_, AppState>, mix: studio::mix::Mix, input: studio::mix::ExportInput) -> Result<Value, EngineError> {
    let ws = state.ws();
    let mix = studio::mix::save(&ws, &mix).map_err(|e| EngineError::new("mix", e, ""))?;
    let (studio, deps) = (state.studio.clone(), MixDeps::of(&state)?);
    tauri::async_runtime::spawn_blocking(move || {
        let (cfg, _) = studio.config(&ws)?;
        let srcs = deps.sources(&mix)?;
        studio::mix::export(&ws, &mix, &srcs, &cfg, &input)
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(|e| EngineError::new("mix", e, ""))
}

/// Recording (E6e): input devices of the system's default audio host.
#[tauri::command]
async fn record_devices() -> Result<Vec<studio::record::Device>, EngineError> {
    let rec = |e: String| EngineError::new("record", e, "");
    tauri::async_runtime::spawn_blocking(studio::record::devices).await.map_err(|e| err(e.to_string()))?.map_err(rec)
}

/// Start recording; with `play`, the given mix preview plays from `from` (overdub).
/// Only files in the preview folder can be played.
#[tauri::command]
async fn record_start(state: State<'_, AppState>, input: studio::record::StartInput) -> Result<studio::record::Status, EngineError> {
    let rec = |e: String| EngineError::new("record", e, "");
    let play = match &input.play {
        Some(p) => {
            let dir = state.preview_dir.canonicalize().map_err(|e| rec(e.to_string()))?;
            let path = p.canonicalize().map_err(|e| rec(format!("{}: {e}", p.display())))?;
            if !path.starts_with(&dir) {
                return Err(rec("only mix previews can be played while recording".into()));
            }
            Some(state.edit_cache.decode(&path).map_err(rec)?)
        }
        None => None,
    };
    let recorder = state.recorder.clone();
    tauri::async_runtime::spawn_blocking(move || recorder.start(input, play)).await.map_err(|e| err(e.to_string()))?.map_err(rec)
}

#[tauri::command]
fn record_status(state: State<'_, AppState>) -> studio::record::Status {
    state.recorder.status()
}

/// Stop recording. Kept recordings become a new take; the answer says where it goes in the mix.
#[tauri::command]
async fn record_stop(state: State<'_, AppState>, input: studio::record::StopInput) -> Result<Option<studio::record::Recorded>, EngineError> {
    let lib = state.library()?;
    let recorder = state.recorder.clone();
    tauri::async_runtime::spawn_blocking(move || recorder.stop(&lib.out_root, &input))
        .await
        .map_err(|e| err(e.to_string()))?
        .map_err(|e| EngineError::new("record", e, ""))
}

/// Open a plugin's own window (E6f-2) under `key`; edits there come back as `plugin-window`
/// events `{event: "state" | "closed", data: {key, state}}`, and `{event: "exited"}` if the
/// window host ended.
#[tauri::command]
async fn plugin_open(state: State<'_, AppState>, key: String, slot: plugin_host::proto::Slot, title: String) -> Result<(), EngineError> {
    let host = state.plugin_windows.clone();
    tauri::async_runtime::spawn_blocking(move || host.open(&key, &slot, &title, false).map(|_| ()))
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r)
        .map_err(|e: String| EngineError::new("plugin", e, ""))
}

#[tauri::command]
async fn plugin_close(state: State<'_, AppState>, key: String) -> Result<(), EngineError> {
    let host = state.plugin_windows.clone();
    tauri::async_runtime::spawn_blocking(move || host.close(&key)).await.map_err(|e| e.to_string()).and_then(|r| r).map_err(|e: String| EngineError::new("plugin", e, ""))
}

/// Plugins (E6f): the last scan, `{dirs, plugins, failed}` (empty before the first scan).
#[tauri::command]
fn plugin_list(state: State<'_, AppState>) -> Value {
    studio::json::read_json(&state.plugin_list).ok().flatten().unwrap_or_else(|| serde_json::json!({"dirs": [], "plugins": [], "failed": []}))
}

/// Scan the standard VST3/CLAP folders plus `dirs` in the plugin host; progress comes as
/// `plugin-event` events. The result is kept for `plugin_list`.
#[tauri::command]
async fn plugin_scan(state: State<'_, AppState>, dirs: Vec<String>) -> Result<Value, EngineError> {
    let path = state.plugin_list.clone();
    let host = studio::plugins::global().map_err(err)?;
    tauri::async_runtime::spawn_blocking(move || {
        let r = host.scan(&dirs)?;
        let v = serde_json::json!({"dirs": dirs, "plugins": r.plugins, "failed": r.failed, "scanned": chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()});
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        studio::json::write_json(&path, &v).map_err(|e| e.to_string())?;
        Ok(v)
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(|e: String| EngineError::new("plugin", e, ""))
}

/// SoundFonts for MIDI tracks (E6d): banks in the workspace folder and the default bank's download.
#[tauri::command]
async fn soundfont_status(state: State<'_, AppState>) -> Result<studio::soundfont::Status, EngineError> {
    Ok(state.soundfonts.status(&state.ws()))
}

/// Start downloading the default bank (about 32 MB); progress shows in `soundfont_status`.
#[tauri::command]
async fn soundfont_install(state: State<'_, AppState>) -> Result<(), EngineError> {
    if state.soundfonts.is_downloading() {
        return Ok(());
    }
    let (sfs, ws) = (state.soundfonts.clone(), state.ws());
    std::thread::spawn(move || {
        let _ = sfs.install(&ws, studio::soundfont::DEFAULT_URL);
    });
    Ok(())
}

/// Read a `.mid` file into parts (one per track and channel with notes) and its tempo.
#[tauri::command]
async fn midi_import(path: String) -> Result<studio::midi::Imported, EngineError> {
    let bytes = std::fs::read(&path).map_err(|e| err(format!("cannot read {path}: {e}")))?;
    studio::midi::import(&bytes).map_err(|e| EngineError::new("midi", e, ""))
}

/// Write one MIDI part as a `.mid` file at the mix tempo, with the mix's chord track as markers.
#[tauri::command]
async fn midi_export(part: studio::midi::MidiPart, tempo: Option<studio::mix::Tempo>, chords: Option<Vec<studio::chords::ChordMark>>, path: String) -> Result<(), EngineError> {
    let tempo = tempo.unwrap_or(studio::mix::Tempo { bpm: 120.0, beats_per_bar: 4, offset: 0.0 });
    let bytes = studio::midi::export(&part, &tempo, &chords.unwrap_or_default()).map_err(|e| EngineError::new("midi", e, ""))?;
    std::fs::write(&path, bytes).map_err(|e| err(format!("cannot write {path}: {e}")))
}

/// Write every MIDI track of a mix as one multi-track `.mid` file (E7c), named after the tracks.
#[tauri::command]
async fn midi_export_mix(mix: studio::mix::Mix, path: String) -> Result<(), EngineError> {
    let tempo = studio::mix::tempo_or_default(&mix);
    let parts: Vec<(String, studio::midi::MidiPart)> = mix.tracks.iter().filter_map(|t| Some((t.name.clone(), t.midi.clone()?))).collect();
    let bytes = studio::midi::export_tracks(&parts, &tempo, &mix.chords).map_err(|e| EngineError::new("midi", e, ""))?;
    std::fs::write(&path, bytes).map_err(|e| err(format!("cannot write {path}: {e}")))
}

// ---- scores: MusicXML import/export, staff view, step input (G5) ----------------------------

fn scerr(e: String) -> EngineError {
    EngineError::new("score", e, "")
}

/// Read a MusicXML score (`.musicxml`, `.xml`, `.mxl`) into parts, tempo, time and key.
#[tauri::command]
async fn score_import(path: String) -> Result<studio::musicxml::ScoreImport, EngineError> {
    let bytes = std::fs::read(&path).map_err(|e| err(format!("cannot read {path}: {e}")))?;
    studio::musicxml::import(&bytes).map_err(scerr)
}

/// The read-only staff of a MIDI part (key from the mix, else detected from the notes).
#[tauri::command]
fn score_layout(part: studio::midi::MidiPart, beats_per_bar: u32, key: Option<String>) -> studio::score::StaffLayout {
    studio::score::layout(&part, beats_per_bar, key.as_deref())
}

/// One step-input key press: the new part and cursor.
#[tauri::command]
fn score_step(part: studio::midi::MidiPart, state: studio::score::StepState, step: studio::score::StepKey, length: f64, key: Option<String>, velocity: u8) -> Result<studio::score::StepOut, EngineError> {
    studio::score::step(&part, &state, &step, length, key.as_deref(), velocity).map_err(scerr)
}

/// Write one MIDI part as a MusicXML score for a notation program.
#[tauri::command]
async fn score_export(name: String, part: studio::midi::MidiPart, tempo: Option<studio::mix::Tempo>, key: Option<String>, path: String) -> Result<(), EngineError> {
    let tempo = tempo.unwrap_or(studio::mix::Tempo { bpm: 120.0, beats_per_bar: 4, offset: 0.0 });
    let xml = studio::score::export_musicxml(&name, &part, tempo.bpm, tempo.beats_per_bar, key.as_deref()).map_err(scerr)?;
    std::fs::write(&path, xml).map_err(|e| err(format!("cannot write {path}: {e}")))
}

// ---- chord track and scale assist (H2) -------------------------------------------------------

fn cherr(e: String) -> EngineError {
    EngineError::new("chords", e, "")
}

/// Check a chord name; returns its canonical spelling (flats when `flats`), or "N.C.".
#[tauri::command]
fn chord_check(name: String, flats: Option<bool>) -> Result<String, EngineError> {
    Ok(studio::chords::parse(&name).map_err(cherr)?.map_or(studio::chords::NO_CHORD.to_string(), |c| c.name(flats.unwrap_or(false))))
}

/// A key's scale, diatonic chords and preset progressions ("C Major", "A minor").
#[tauri::command]
fn chord_key_info(key: String) -> Result<studio::chords::KeyInfo, EngineError> {
    Ok(studio::chords::key_info(&studio::chords::Key::parse(&key).map_err(cherr)?))
}

/// One accompaniment pattern for the chord track, as a MIDI part (the page adds it as a track).
#[tauri::command]
fn chord_accompany(chords: Vec<studio::chords::ChordMark>, beats_per_bar: u32, pattern: studio::chords::Pattern) -> Result<studio::midi::MidiPart, EngineError> {
    studio::chords::accompany(&chords, beats_per_bar, pattern).map_err(cherr)
}

/// Suggest a chord per bar: pitch-class energy of each bar (the audible audio tracks' chroma and
/// the audible MIDI tracks' notes, E7 transcriptions included) matched against the diatonic
/// triads of the mix's key, or of the key detected from the same energy when the mix has none.
#[tauri::command]
async fn chord_suggest(state: State<'_, AppState>, mix: studio::mix::Mix) -> Result<studio::chords::Suggestion, EngineError> {
    use studio::chords;
    let deps = MixDeps::of(&state)?;
    tauri::async_runtime::spawn_blocking(move || {
        let tempo = studio::mix::tempo_or_default(&mix);
        let on = studio::mix::audible(&mix);
        // audio: the audible clip tracks only (MIDI is read from its notes, no SoundFont needed)
        let mut audio_mix = mix.clone();
        audio_mix.chords.clear();
        for (t, on) in audio_mix.tracks.iter_mut().zip(&on) {
            if t.midi.is_some() || !on {
                t.midi = None;
                t.clips.clear();
            }
        }
        let audio = if audio_mix.tracks.iter().any(|t| !t.clips.is_empty()) {
            let srcs = studio::mix::load_sources(&audio_mix, &deps.cache, |take, variant| {
                let t = deps.lib.get(take)?;
                Some((variant_path(&t, variant).ok()?, PathBuf::from(t["dir"].as_str()?)))
            })?;
            studio::mix::render_sum(&audio_mix, &srcs).ok()
        } else {
            None
        };
        let parts: Vec<&studio::midi::MidiPart> = mix.tracks.iter().zip(&on).filter(|(_, on)| **on).filter_map(|(t, _)| t.midi.as_ref()).collect();
        let note_end = parts.iter().map(|p| p.end_beat()).fold(0.0, f64::max);
        let secs = audio.as_ref().map_or(0.0, |a| a.seconds()).max(studio::midi::beat_secs(note_end, &tempo));
        let bars = chords::bar_count(secs, &tempo);
        let from_audio = audio.as_ref().map(|a| {
            let (frames, hop) = studio::post::musical::chroma_frames(a);
            chords::bar_chroma_audio(&frames, hop, &tempo, bars)
        });
        let from_notes = chords::bar_chroma_notes(&parts, tempo.beats_per_bar, bars);
        let per_bar = chords::combine(from_audio.as_deref().unwrap_or(&[]), &from_notes);
        let (key, key_r) = match mix.key.as_deref() {
            Some(k) => (chords::Key::parse(k)?, None),
            None => {
                let g = studio::post::musical::key_guesses(&chords::total(&per_bar));
                let best = g.first().ok_or("the mix has no pitched sound to suggest chords from")?;
                (chords::Key::parse(&best.key)?, Some(best.r))
            }
        };
        let (suggested, bars_with_sound, mean_r) = chords::suggest(&per_bar, &key, tempo.beats_per_bar);
        if suggested.is_empty() {
            return Err("the mix has no pitched sound to suggest chords from".to_string());
        }
        Ok(chords::Suggestion { key: key.name(), key_r, chords: suggested, bars: bars_with_sound, mean_r })
    })
    .await
    .map_err(|e| err(e.to_string()))?
    .map_err(cherr)
}

#[tauri::command]
async fn trash_take(state: State<'_, AppState>, id: String) -> Result<bool, EngineError> {
    state.library()?.trash(&id).map_err(|e| err(e.to_string()))
}

/// Every tunable generation setting for one quality preset: value, source layer, range, help.
#[tauri::command]
async fn knob_table(state: State<'_, AppState>, quality: Option<String>) -> Result<Value, EngineError> {
    let tier = state.tier()?;
    state.studio.knob_table(&state.ws(), quality.as_deref(), &tier).map_err(err)
}

/// Save a workspace override (dotted key). Returns the config problems after the change.
#[tauri::command]
async fn set_setting(state: State<'_, AppState>, key: String, value: Value) -> Result<Vec<String>, EngineError> {
    state.studio.set_config(&state.ws(), &key, Some(value)).map_err(err)
}

/// Remove a workspace override, falling back to the built-in value.
#[tauri::command]
async fn unset_setting(state: State<'_, AppState>, key: String) -> Result<Vec<String>, EngineError> {
    state.studio.set_config(&state.ws(), &key, None).map_err(err)
}

/// The effective workspace config and which dotted keys the person changed.
#[tauri::command]
async fn get_config(state: State<'_, AppState>) -> Result<Value, EngineError> {
    state.studio.config_view(&state.ws()).map_err(err)
}

/// Save a style into the workspace. Returns its id.
#[tauri::command]
async fn save_style(state: State<'_, AppState>, style: Value) -> Result<String, EngineError> {
    state.studio.save_style(&state.ws(), &style).map_err(err)
}

/// Move the workspace copy of a style to the workspace trash.
#[tauri::command]
async fn delete_style(state: State<'_, AppState>, id: String) -> Result<bool, EngineError> {
    state.studio.delete_style(&state.ws(), &id).map_err(err)
}

/// Facts for the first-run wizard: GPU, ACE-Step folders found, whether the engine is ready.
#[tauri::command]
async fn setup_check(state: State<'_, AppState>) -> Result<Value, EngineError> {
    let s = state.settings();
    let check = setup::check(&state.setup_layout);
    let current = (!s.ace_step_dir.trim().is_empty()).then(|| inspect_folder(&state, s.ace_step_dir.trim(), &s.workspace_dir));
    Ok(serde_json::json!({
        "check": check,
        "engine_ready": launch_for(&s, &state.worker_script).is_ok(),
        "settings": s,
        "current": current,
    }))
}

fn inspect_folder(state: &AppState, dir: &str, ws: &str) -> setup::FolderInfo {
    let dir = PathBuf::from(dir);
    let (cfg, _) = state.studio.config(Path::new(ws)).unwrap_or_default();
    let needed = setup::needed_models(&cfg, &current_tier(&cfg));
    setup::inspect(&dir, &studio::pipeline::checkpoints_dir(&cfg, &dir), &needed)
}

/// What an ACE-Step folder already has (for a folder the person typed or picked).
#[tauri::command]
async fn setup_inspect(state: State<'_, AppState>, dir: String, workspace_dir: String) -> Result<setup::FolderInfo, EngineError> {
    Ok(inspect_folder(&state, &dir, &workspace_dir))
}

/// Start (or resume) installing / completing ACE-Step. Progress arrives as `setup-status` events.
#[tauri::command]
async fn setup_start(state: State<'_, AppState>, request: setup::SetupRequest) -> Result<(), EngineError> {
    let ws = PathBuf::from(request.workspace_dir.trim());
    if request.workspace_dir.trim().is_empty() {
        return Err(EngineError::new("workspace_unset", "no workspace folder given", ""));
    }
    let (cfg, _) = state.studio.config(&ws).map_err(err)?;
    let needed = setup::needed_models(&cfg, &current_tier(&cfg));
    let ckpt_dir = studio::pipeline::checkpoints_dir(&cfg, Path::new(request.ace_dir.trim()));
    let (settings, path) = (state.settings.clone(), state.settings_path.clone());
    let on_success = Box::new(move |r: &setup::SetupRequest| {
        let mut s = lock_settings(&settings);
        s.ace_step_dir = r.ace_dir.trim().to_string();
        s.workspace_dir = r.workspace_dir.trim().to_string();
        settings::save(&path, &s).map_err(|e| format!("cannot save settings: {e}"))?;
        *settings.lock().unwrap_or_else(|e| e.into_inner()) = s;
        Ok(())
    });
    state.setup.start(setup::Job { request, layout: state.setup_layout.clone(), ckpt_dir, needed, on_success })
}

#[tauri::command]
fn setup_status(state: State<AppState>) -> setup::SetupView {
    state.setup.view()
}

#[tauri::command]
fn setup_cancel(state: State<AppState>) -> bool {
    state.setup.cancel()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            let settings_path = app.path().app_config_dir()?.join("settings.json");
            let resources = app.path().resource_dir()?.join("resources");
            let worker_script = resources.join("ace_worker.py");
            let studio = Arc::new(Studio { defaults_dir: resources.join("defaults") });
            let settings = Arc::new(Mutex::new(settings::load(&settings_path)));
            let handle = app.handle().clone();
            let engine = Engine::new(move |status: EngineStatus| {
                let _ = handle.emit("engine-status", status);
            });
            let env = {
                let (settings, studio, script) = (settings.clone(), studio.clone(), worker_script.clone());
                Box::new(move || {
                    let s = lock_settings(&settings);
                    let (launch, ace_dir) = launch_for(&s, &script)?;
                    let ws = PathBuf::from(&s.workspace_dir);
                    let (cfg, _) = studio.config(&ws).map_err(err)?;
                    let tier = current_tier(&cfg);
                    Ok(RunEnv { launch, ace_dir, ws, cfg, tier })
                })
            };
            let handle = app.handle().clone();
            let queue = Queue::new(engine.clone(), env, move |view: QueueView| {
                let _ = handle.emit("queue-status", view);
            });
            let handle = app.handle().clone();
            let setup = setup::Setup::new(Arc::new(setup::RealHost), move |view: setup::SetupView| {
                let _ = handle.emit("setup-status", view);
            });
            let setup_layout = setup::Layout { root: app.path().app_local_data_dir()?.join("engine") };
            // third-party plugins run in this same executable started as the plugin host (E6f)
            let host_cmd = vec![std::env::current_exe()?.into_os_string(), plugin_host::proto::HOST_ARG.into()];
            let plugin_host = Arc::new(studio::plugins::PluginHost::new(host_cmd.clone(), app.path().app_cache_dir()?.join("plugin-io")));
            let handle = app.handle().clone();
            plugin_host.on_event(move |ev, data| {
                let _ = handle.emit("plugin-event", serde_json::json!({"event": ev, "data": data}));
            });
            studio::plugins::set_global(plugin_host);
            let plugin_windows = Arc::new(studio::plugins::PluginHost::new(host_cmd, app.path().app_cache_dir()?.join("plugin-io-windows")));
            let handle = app.handle().clone();
            plugin_windows.on_event(move |ev, data| {
                let _ = handle.emit("plugin-window", serde_json::json!({"event": ev, "data": data}));
            });
            let plugin_list = app.path().app_data_dir()?.join("plugins.json");
            let preview_dir = app.path().app_cache_dir()?.join("preview");
            let _ = std::fs::remove_dir_all(&preview_dir); // previews are throwaway; start clean
            app.manage(AppState { edit_cache: Default::default(), edit_rev: Default::default(), mix_cache: Default::default(), preview_dir, engine, queue, studio, settings, settings_path, worker_script, setup, setup_layout, stems: Default::default(), finesep: Default::default(), finesep_dl: Default::default(), basemodel: Default::default(), transcriber: Default::default(), midi_cache: Default::default(), soundfonts: Default::default(), recorder: Default::default(), plugin_list, plugin_windows });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_app_info,
            get_settings,
            save_settings,
            engine_status,
            engine_log,
            gpu_info,
            studio_overview,
            plan_track,
            enqueue,
            enqueue_ai_edit,
            queue_status,
            cancel_job,
            restart_engine,
            list_takes,
            get_take,
            annotate_take,
            trash_take,
            finalize_take,
            edit_open,
            edit_render,
            music_analyze,
            spectrogram,
            master_preview,
            mix_list,
            mix_get,
            mix_save,
            mix_delete,
            mix_render,
            mix_measure,
            mix_export,
            soundfont_status,
            enqueue_perform,
            perform_settle,
            perform_results,
            enqueue_add_track,
            addtrack_results,
            addtrack_estimate,
            basemodel_status,
            basemodel_install,
            basemodel_cancel,
            enqueue_accomp,
            accomp_results,
            accomp_plan,
            soundfont_install,
            record_devices,
            record_start,
            record_status,
            record_stop,
            plugin_list,
            plugin_scan,
            plugin_open,
            plugin_close,
            midi_import,
            midi_export,
            midi_export_mix,
            score_import,
            score_layout,
            score_step,
            score_export,
            chord_check,
            chord_key_info,
            chord_accompany,
            chord_suggest,
            mix_versions,
            mix_save_version,
            mix_version,
            mix_delete_version,
            edit_versions,
            edit_save_version,
            edit_version,
            edit_delete_version,
            stems_status,
            stems_install,
            stems_start,
            stems_cancel,
            finesep_catalog,
            finesep_download,
            finesep_download_cancel,
            finesep_import,
            finesep_sessions,
            finesep_create,
            finesep_open,
            finesep_run,
            finesep_cancel,
            finesep_preview,
            finesep_report,
            finesep_make,
            finesep_delete,
            transcribe_status,
            transcribe_install,
            transcribe_start,
            transcribe_cancel,
            transcribe_last,
            transcribe_rebuild,
            transcribe_kinds,
            knob_table,
            set_setting,
            unset_setting,
            get_config,
            save_style,
            delete_style,
            setup_check,
            setup_inspect,
            setup_start,
            setup_status,
            setup_cancel
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                // Free the GPU: never leave a Python worker behind after the window closes.
                app.state::<AppState>().engine.shutdown();
                // Stop a running install too (its downloads resume next time).
                app.state::<AppState>().setup.cancel();
            }
        });
}

#[cfg(test)]
mod tests {
    #[test]
    fn app_info_reports_crate_version() {
        assert_eq!(super::app_info().version, env!("CARGO_PKG_VERSION"));
    }

    /// The updater compares tauri.conf.json's version; the release tag and package.json must agree.
    #[test]
    fn versions_agree_across_manifests() {
        let conf: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let pkg: serde_json::Value = serde_json::from_str(include_str!("../../package.json")).unwrap();
        assert_eq!(conf["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(pkg["version"], env!("CARGO_PKG_VERSION"));
    }
}
