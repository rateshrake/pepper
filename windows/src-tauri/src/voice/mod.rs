// On-device 3-stage voice engine (sherpa-onnx):
//   Stage 1: Silero VAD (~0.6 MB, always on while armed, 1 thread)
//   Stage 2: Zipformer KWS (3.3 MB, voiced audio only, 1 thread, wake word "PEPPER")
//   Stage 3: Whisper int8 (lazy-loaded on first wake, unloaded after idle timeout)
//
// Emits:
//   - `voice-state`   { state, reason?, model?, micRate? }
//   - `voice-caption` { id, text, final, audioMs, decodeMs, model }
//   - `voice-level`   { rms } (only while Settings -> Voice enables the level meter)

pub mod audio;
pub mod models;
pub mod personalize;
pub mod pipeline;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{bounded, Receiver, Sender, TryRecvError};
use serde::Serialize;
use sherpa_onnx::{
    KeywordSpotter, KeywordSpotterConfig, OfflineRecognizer, OfflineRecognizerConfig,
    OnlineRecognizer, SileroVadModelConfig, VadModelConfig, VoiceActivityDetector,
};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::settings::VoicePref;
use crate::Shared;
use audio::{rms, FRAME_SAMPLES, MIC_RETRY_BACKOFF, TARGET_SAMPLE_RATE};
use models::{find_kws_model, find_vad_model, find_whisper_model, model_roots, VoiceModelInfo};
use personalize::{
    create_kws_probe_recognizer, default_profile_status, delete_profile, discover_bpe_tokens,
    load_profile, load_valid_kws_tokens, save_profile, trim_silence, AcousticMatcher, EnrollAction,
    EnrollmentSession, VoiceEnrollEvent, VoiceProfile, VoiceProfileStatus,
};
use pipeline::{clean_transcript, format_keywords_lines, Action, Cascade};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStateEvent {
    pub state: String,
    pub model: String,
    pub reason: Option<String>,
    pub loaded: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceCaptionEvent {
    pub id: u64,
    pub text: String,
    #[serde(rename = "final")]
    pub is_final: bool,
    pub audio_ms: u64,
    pub decode_ms: u64,
    pub model: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceLevelEvent {
    pub rms: f32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceStatus {
    pub enabled: bool,
    pub state: String,
    pub model: String,
    pub model_loaded: bool,
    pub reason: Option<String>,
    pub models_ready: bool,
    pub personalized: bool,
}

enum ControlMsg {
    Reconfigure(VoicePref),
    StartEnroll,
    FinishEnroll,
    CancelEnroll,
    ReloadProfile,
    Stop,
}

enum DecodeJob {
    Warm {
        model_id: String,
        threads: u32,
    },
    Transcribe {
        id: u64,
        audio: Vec<f32>,
        is_final: bool,
        model_id: String,
        threads: u32,
    },
    Unload,
    Shutdown,
}

enum DecodeResult {
    Loaded(bool),
    Caption {
        id: u64,
        text: String,
        is_final: bool,
        audio_ms: u64,
        decode_ms: u64,
        model: String,
    },
    Unloaded,
}

#[derive(Default)]
struct Inner {
    worker: Option<JoinHandle<()>>,
    ctl_tx: Option<Sender<ControlMsg>>,
    state: String,
    model: String,
    reason: Option<String>,
    model_loaded: bool,
    enabled: bool,
}

pub struct VoiceEngine {
    inner: Mutex<Inner>,
    level_meter: Arc<AtomicBool>,
}

impl Default for VoiceEngine {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                state: "off".into(),
                model: models::DEFAULT_MODEL_ID.into(),
                ..Inner::default()
            }),
            level_meter: Arc::new(AtomicBool::new(false)),
        }
    }
}

impl VoiceEngine {
    pub fn apply(&self, app: &AppHandle, pref: &VoicePref) {
        if pref.enabled {
            let sent = {
                let g = self.inner.lock().unwrap();
                g.ctl_tx
                    .as_ref()
                    .is_some_and(|tx| tx.send(ControlMsg::Reconfigure(pref.clone())).is_ok())
            };
            if !sent {
                self.start_worker(app.clone(), pref.clone(), false, false);
            }
        } else {
            self.stop_worker(app);
        }
    }

    pub fn start_enrollment(&self, app: &AppHandle, pref: &VoicePref) -> Result<(), String> {
        let roots = model_roots(app);
        if find_vad_model(&roots).is_none() || find_kws_model(&roots).is_none() {
            return Err("Voice models (VAD/KWS) are not ready yet.".into());
        }
        let sent = {
            let g = self.inner.lock().unwrap();
            g.ctl_tx
                .as_ref()
                .is_some_and(|tx| tx.send(ControlMsg::StartEnroll).is_ok())
        };
        if !sent {
            self.start_worker(app.clone(), pref.clone(), true, !pref.enabled);
        }
        Ok(())
    }

    pub fn finish_enrollment(&self) {
        let tx = self.inner.lock().unwrap().ctl_tx.clone();
        if let Some(tx) = tx {
            let _ = tx.send(ControlMsg::FinishEnroll);
        }
    }

    pub fn cancel_enrollment(&self) {
        let tx = self.inner.lock().unwrap().ctl_tx.clone();
        if let Some(tx) = tx {
            let _ = tx.send(ControlMsg::CancelEnroll);
        }
    }

    pub fn reload_profile(&self) {
        let tx = self.inner.lock().unwrap().ctl_tx.clone();
        if let Some(tx) = tx {
            let _ = tx.send(ControlMsg::ReloadProfile);
        }
    }

    fn mark_worker_exited(&self) {
        let mut g = self.inner.lock().unwrap();
        g.ctl_tx = None;
        g.enabled = false;
        g.state = "off".into();
        g.model_loaded = false;
    }

    fn start_worker(
        &self,
        app: AppHandle,
        pref: VoicePref,
        start_enrolling: bool,
        stop_after_enroll: bool,
    ) {
        let old_handle = {
            let mut g = self.inner.lock().unwrap();
            g.worker.take()
        };
        if let Some(h) = old_handle {
            let _ = h.join();
        }

        let (ctl_tx, ctl_rx) = bounded::<ControlMsg>(16);
        let level_meter = self.level_meter.clone();
        {
            let mut g = self.inner.lock().unwrap();
            g.enabled = pref.enabled;
            g.model = pref.model.clone();
            g.state = if start_enrolling { "enrolling" } else { "armed" }.into();
            g.reason = None;
            g.ctl_tx = Some(ctl_tx);
        }
        let app_clone = app.clone();
        let handle = thread::Builder::new()
            .name("pepper-voice".into())
            .spawn(move || {
                run_worker(
                    app_clone,
                    pref,
                    ctl_rx,
                    level_meter,
                    start_enrolling,
                    stop_after_enroll,
                )
            })
            .expect("spawn voice worker");
        self.inner.lock().unwrap().worker = Some(handle);
    }

    fn stop_worker(&self, app: &AppHandle) {
        let (tx, handle) = {
            let mut g = self.inner.lock().unwrap();
            g.enabled = false;
            g.state = "off".into();
            g.reason = None;
            g.model_loaded = false;
            (g.ctl_tx.take(), g.worker.take())
        };
        if let Some(tx) = tx {
            let _ = tx.send(ControlMsg::Stop);
        }
        if let Some(h) = handle {
            let _ = h.join();
        }
        let model = self.inner.lock().unwrap().model.clone();
        let _ = app.emit(
            "voice-state",
            VoiceStateEvent {
                state: "off".into(),
                model,
                reason: None,
                loaded: false,
            },
        );
    }

    fn set_snapshot(&self, state: &str, model: &str, reason: Option<String>, loaded: bool) {
        let mut g = self.inner.lock().unwrap();
        g.state = state.into();
        g.model = model.into();
        g.reason = reason;
        g.model_loaded = loaded;
    }

    fn status(&self, app: &AppHandle) -> VoiceStatus {
        let roots = model_roots(app);
        let models_ready = find_vad_model(&roots).is_some()
            && find_kws_model(&roots).is_some()
            && !models::list_whisper_models(&roots).is_empty();
        let personalized = load_profile().is_some();
        let g = self.inner.lock().unwrap();
        VoiceStatus {
            enabled: g.enabled,
            state: g.state.clone(),
            model: g.model.clone(),
            model_loaded: g.model_loaded,
            reason: g.reason.clone(),
            models_ready,
            personalized,
        }
    }
}

fn emit_state(app: &AppHandle, state: &str, model: &str, reason: Option<String>, loaded: bool) {
    if let Some(engine) = app.try_state::<VoiceEngine>() {
        engine.set_snapshot(state, model, reason.clone(), loaded);
    }
    let _ = app.emit(
        "voice-state",
        VoiceStateEvent {
            state: state.into(),
            model: model.into(),
            reason,
            loaded,
        },
    );
}

fn create_vad(vad_path: &std::path::Path) -> Result<VoiceActivityDetector, String> {
    let mut cfg = VadModelConfig::default();
    cfg.silero_vad = SileroVadModelConfig {
        model: Some(vad_path.to_string_lossy().into_owned()),
        threshold: 0.5,
        min_silence_duration: 0.5,
        min_speech_duration: 0.2,
        window_size: FRAME_SAMPLES as i32,
        max_speech_duration: 20.0,
    };
    cfg.sample_rate = TARGET_SAMPLE_RATE as i32;
    cfg.num_threads = 1;
    cfg.provider = Some("cpu".into());
    VoiceActivityDetector::create(&cfg, 30.0)
        .ok_or_else(|| "Failed to initialize Silero VAD".into())
}

fn create_kws(kws_paths: &models::KwsModelPaths) -> Result<KeywordSpotter, String> {
    let mut cfg = KeywordSpotterConfig::default();
    cfg.model_config.transducer.encoder = Some(kws_paths.encoder.to_string_lossy().into_owned());
    cfg.model_config.transducer.decoder = Some(kws_paths.decoder.to_string_lossy().into_owned());
    cfg.model_config.transducer.joiner = Some(kws_paths.joiner.to_string_lossy().into_owned());
    cfg.model_config.tokens = Some(kws_paths.tokens.to_string_lossy().into_owned());
    cfg.model_config.num_threads = 1;
    cfg.model_config.provider = Some("cpu".into());
    cfg.model_config.modeling_unit = Some("bpe".into());
    cfg.keywords_file = Some(kws_paths.keywords_file.to_string_lossy().into_owned());
    cfg.max_active_paths = 4;
    cfg.num_trailing_blanks = 1;
    cfg.keywords_score = 1.5;
    cfg.keywords_threshold = 0.175;
    KeywordSpotter::create(&cfg).ok_or_else(|| "Failed to initialize KeywordSpotter".into())
}

pub fn create_whisper(
    paths: &models::WhisperModelPaths,
    threads: u32,
) -> Result<OfflineRecognizer, String> {
    let mut cfg = OfflineRecognizerConfig::default();
    cfg.model_config.whisper.encoder = Some(paths.encoder.to_string_lossy().into_owned());
    cfg.model_config.whisper.decoder = Some(paths.decoder.to_string_lossy().into_owned());
    cfg.model_config.whisper.language = Some("en".into());
    cfg.model_config.whisper.task = Some("transcribe".into());
    cfg.model_config.whisper.tail_paddings = -1;
    cfg.model_config.tokens = Some(paths.tokens.to_string_lossy().into_owned());
    cfg.model_config.num_threads = threads.clamp(1, 8) as i32;
    cfg.model_config.provider = Some("cpu".into());
    cfg.decoding_method = Some("greedy_search".into());
    OfflineRecognizer::create(&cfg)
        .ok_or_else(|| format!("Failed to load Whisper model '{}'", paths.id))
}

fn spawn_decode_thread(
    app: AppHandle,
    job_rx: Receiver<DecodeJob>,
    res_tx: Sender<DecodeResult>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("pepper-whisper".into())
        .spawn(move || {
            let mut recognizer: Option<(String, u32, OfflineRecognizer)> = None;
            let roots = model_roots(&app);

            let ensure_loaded = |rec: &mut Option<(String, u32, OfflineRecognizer)>,
                                 model_id: &str,
                                 threads: u32|
             -> Result<(), String> {
                let matches = rec
                    .as_ref()
                    .is_some_and(|(id, t, _)| id == model_id && *t == threads);
                if matches {
                    return Ok(());
                }
                *rec = None;
                let paths = find_whisper_model(&roots, model_id)
                    .or_else(|| find_whisper_model(&roots, models::DEFAULT_MODEL_ID))
                    .ok_or_else(|| format!("Whisper model '{model_id}' not found"))?;
                let start = Instant::now();
                let r = create_whisper(&paths, threads)?;
                crate::log::line(format!(
                    "voice loaded whisper {} ({} threads) in {} ms",
                    paths.id,
                    threads,
                    start.elapsed().as_millis()
                ));
                *rec = Some((paths.id, threads, r));
                Ok(())
            };

            while let Ok(job) = job_rx.recv() {
                match job {
                    DecodeJob::Warm { model_id, threads } => {
                        let ok = match ensure_loaded(&mut recognizer, &model_id, threads) {
                            Ok(()) => true,
                            Err(err) => {
                                crate::log::line(format!("voice whisper warm failed: {err}"));
                                false
                            }
                        };
                        let _ = res_tx.send(DecodeResult::Loaded(ok));
                    }
                    DecodeJob::Transcribe {
                        id,
                        audio,
                        is_final,
                        model_id,
                        threads,
                    } => {
                        let audio_ms =
                            (audio.len() as u64 * 1000) / (TARGET_SAMPLE_RATE as u64);
                        if let Err(err) = ensure_loaded(&mut recognizer, &model_id, threads) {
                            crate::log::line(format!("voice whisper load failed: {err}"));
                            if is_final {
                                let _ = res_tx.send(DecodeResult::Caption {
                                    id,
                                    text: String::new(),
                                    is_final: true,
                                    audio_ms,
                                    decode_ms: 0,
                                    model: model_id,
                                });
                            }
                            continue;
                        }
                        let (loaded_id, _, rec) = recognizer.as_ref().unwrap();
                        let t0 = Instant::now();
                        // Pad 0.5 s of trailing silence so Whisper never clips the final word.
                        let mut padded = audio;
                        padded.extend(std::iter::repeat_n(0.0f32, TARGET_SAMPLE_RATE / 2));
                        let stream = rec.create_stream();
                        stream.accept_waveform(TARGET_SAMPLE_RATE as i32, &padded);
                        rec.decode(&stream);
                        let raw = stream
                            .get_result()
                            .map(|r| r.text)
                            .unwrap_or_default();
                        let decode_ms = t0.elapsed().as_millis() as u64;
                        let text = clean_transcript(&raw);
                        let _ = res_tx.send(DecodeResult::Caption {
                            id,
                            text,
                            is_final,
                            audio_ms,
                            decode_ms,
                            model: loaded_id.clone(),
                        });
                    }
                    DecodeJob::Unload => {
                        if recognizer.take().is_some() {
                            crate::log::line("voice unloaded idle whisper model");
                        }
                        let _ = res_tx.send(DecodeResult::Unloaded);
                    }
                    DecodeJob::Shutdown => break,
                }
            }
        })
        .expect("spawn whisper thread")
}

fn run_worker(
    app: AppHandle,
    mut pref: VoicePref,
    ctl_rx: Receiver<ControlMsg>,
    level_meter: Arc<AtomicBool>,
    start_enrolling: bool,
    mut stop_after_enroll: bool,
) {
    let roots = model_roots(&app);
    let Some(vad_path) = find_vad_model(&roots) else {
        emit_state(
            &app,
            "error",
            &pref.model,
            Some("Missing vad/silero_vad.onnx. Run scripts/fetch-voice-models.mjs.".into()),
            false,
        );
        return;
    };
    let Some(kws_paths) = find_kws_model(&roots) else {
        emit_state(
            &app,
            "error",
            &pref.model,
            Some("Missing kws/ model files. Run scripts/fetch-voice-models.mjs.".into()),
            false,
        );
        return;
    };

    let vad = match create_vad(&vad_path) {
        Ok(v) => v,
        Err(err) => {
            emit_state(&app, "error", &pref.model, Some(err), false);
            return;
        }
    };
    let kws = match create_kws(&kws_paths) {
        Ok(k) => k,
        Err(err) => {
            emit_state(&app, "error", &pref.model, Some(err), false);
            return;
        }
    };

    let mut profile: Option<VoiceProfile> = load_profile();
    let mut acoustic_matcher = AcousticMatcher::new(
        profile
            .as_ref()
            .map(|p| p.templates.clone())
            .unwrap_or_default(),
    );
    let make_kws_stream = |sensitivity: f64, prof: &Option<VoiceProfile>| {
        let learned = prof.as_ref().map(|p| p.learned_bpe.as_slice()).unwrap_or(&[]);
        kws.create_stream_with_keywords(&format_keywords_lines(sensitivity, learned))
    };
    let mut kws_stream = make_kws_stream(pref.wake_sensitivity, &profile);

    // Audio channel (bounded so audio thread never blocks).
    let (pcm_tx, pcm_rx) = bounded::<Vec<f32>>(64);
    let mic_err = Arc::new(AtomicBool::new(false));
    let mut mic_stream: Option<cpal::Stream> = None;
    let mut next_mic_attempt = Instant::now();

    // Decode thread (lazy Whisper).
    let (job_tx, job_rx) = bounded::<DecodeJob>(4);
    let (res_tx, res_rx) = bounded::<DecodeResult>(8);
    let decode_handle = spawn_decode_thread(app.clone(), job_rx, res_tx);

    let mut cascade = Cascade::new(pref.live_partials);
    let mut decoder_busy = false;
    let mut model_loaded = false;
    let mut last_decode_at = Instant::now();
    let mut utt_seq: u64 = 0;
    let mut last_level_emit = Instant::now();
    let mut last_kws_hit = false;

    // Optional enrollment state (only allocated while training in Settings -> Voice).
    let mut enrollment: Option<EnrollmentSession> = None;
    let mut probe_rec: Option<OnlineRecognizer> = None;
    let valid_kws_tokens = load_valid_kws_tokens(&kws_paths.tokens);

    if start_enrolling {
        let sess = EnrollmentSession::new(Instant::now());
        probe_rec = create_kws_probe_recognizer(&kws_paths);
        let _ = app.emit(
            "voice-enroll",
            sess.make_event("waiting", Some("Ready — call “Pepper” naturally".into()), None),
        );
        enrollment = Some(sess);
        if !stop_after_enroll {
            emit_state(&app, "armed", &pref.model, None, false);
        }
    } else {
        emit_state(&app, "armed", &pref.model, None, false);
    }

    let finish_enroll = |app: &AppHandle,
                             enrollment: &mut Option<EnrollmentSession>,
                             probe_rec: &mut Option<OnlineRecognizer>,
                             profile: &mut Option<VoiceProfile>,
                             acoustic_matcher: &mut AcousticMatcher,
                             kws_stream: &mut sherpa_onnx::OnlineStream,
                             sensitivity: f64|
     -> bool {
        let Some(sess) = enrollment.as_ref() else {
            return false;
        };
        match sess.build_profile() {
            Ok(built) => {
                if let Err(err) = save_profile(&built) {
                    crate::log::line(format!("voice profile save failed: {err}"));
                    let _ = app.emit(
                        "voice-enroll",
                        sess.make_event("error", Some(format!("Failed to save profile: {err}")), None),
                    );
                    return false;
                }
                let status = built.to_status();
                let ev = sess.make_event(
                    "saved",
                    Some(format!(
                        "Personalized profile saved ({} samples)!",
                        built.sample_count
                    )),
                    None,
                );
                *acoustic_matcher = AcousticMatcher::new(built.templates.clone());
                *profile = Some(built);
                *kws_stream = make_kws_stream(sensitivity, profile);
                *enrollment = None;
                *probe_rec = None;
                let _ = app.emit("voice-enroll", ev);
                let _ = app.emit("voice-profile-changed", status);
                true
            }
            Err(err) => {
                let _ = app.emit("voice-enroll", sess.make_event("rejected", Some(err), None));
                false
            }
        }
    };

    loop {
        // 1. Handle control messages.
        match ctl_rx.try_recv() {
            Ok(ControlMsg::Stop) | Err(TryRecvError::Disconnected) => break,
            Ok(ControlMsg::Reconfigure(next)) => {
                let sens_changed = (next.wake_sensitivity - pref.wake_sensitivity).abs() > 1e-4;
                let model_changed = next.model != pref.model || next.threads != pref.threads;
                if next.enabled {
                    stop_after_enroll = false;
                }
                pref = next;
                cascade.live_partials = pref.live_partials;
                if sens_changed {
                    kws_stream = make_kws_stream(pref.wake_sensitivity, &profile);
                }
                if model_changed && model_loaded {
                    let _ = job_tx.try_send(DecodeJob::Unload);
                    model_loaded = false;
                }
                emit_state(&app, cascade.phase_name(), &pref.model, None, model_loaded);
            }
            Ok(ControlMsg::StartEnroll) => {
                let sess = EnrollmentSession::new(Instant::now());
                if probe_rec.is_none() {
                    probe_rec = create_kws_probe_recognizer(&kws_paths);
                }
                let _ = app.emit(
                    "voice-enroll",
                    sess.make_event("waiting", Some("Ready — call “Pepper” naturally".into()), None),
                );
                enrollment = Some(sess);
                acoustic_matcher.clear_buffer();
                kws.reset(&kws_stream);
                last_kws_hit = false;
            }
            Ok(ControlMsg::FinishEnroll) => {
                let saved = finish_enroll(
                    &app,
                    &mut enrollment,
                    &mut probe_rec,
                    &mut profile,
                    &mut acoustic_matcher,
                    &mut kws_stream,
                    pref.wake_sensitivity,
                );
                if saved && stop_after_enroll {
                    break;
                }
            }
            Ok(ControlMsg::CancelEnroll) => {
                if let Some(sess) = enrollment.take() {
                    probe_rec = None;
                    let _ = app.emit(
                        "voice-enroll",
                        sess.make_event("cancelled", Some("Personalization cancelled.".into()), None),
                    );
                }
                if stop_after_enroll {
                    break;
                }
            }
            Ok(ControlMsg::ReloadProfile) => {
                profile = load_profile();
                acoustic_matcher = AcousticMatcher::new(
                    profile
                        .as_ref()
                        .map(|p| p.templates.clone())
                        .unwrap_or_default(),
                );
                kws_stream = make_kws_stream(pref.wake_sensitivity, &profile);
            }
            Err(TryRecvError::Empty) => {}
        }

        // 2. Drain decode results.
        while let Ok(res) = res_rx.try_recv() {
            match res {
                DecodeResult::Loaded(ok) => {
                    model_loaded = ok;
                    decoder_busy = false;
                    emit_state(&app, cascade.phase_name(), &pref.model, None, model_loaded);
                }
                DecodeResult::Caption {
                    id,
                    text,
                    is_final,
                    audio_ms,
                    decode_ms,
                    model,
                } => {
                    decoder_busy = false;
                    last_decode_at = Instant::now();
                    if !text.is_empty() || is_final {
                        let _ = app.emit(
                            "voice-caption",
                            VoiceCaptionEvent {
                                id,
                                text: text.clone(),
                                is_final,
                                audio_ms,
                                decode_ms,
                                model,
                            },
                        );
                    }
                    if is_final {
                        cascade.on_final_done();
                        emit_state(&app, "armed", &pref.model, None, model_loaded);
                        if pref.slm_enabled && !text.trim().is_empty() {
                            let active_win = crate::platform::active_external_window()
                                .map(|(app_name, _)| app_name)
                                .unwrap_or_else(|| "Desktop".to_string());
                            crate::slm::dispatch_voice_transcript(
                                app.clone(),
                                id,
                                text,
                                active_win,
                                pref.slm_auto_execute,
                                pref.slm_backend.clone(),
                            );
                        }
                    }
                }
                DecodeResult::Unloaded => {
                    model_loaded = false;
                    emit_state(&app, cascade.phase_name(), &pref.model, None, false);
                }
            }
        }

        // 3. Ensure microphone stream is live (auto-retry every 2 s on error/disconnect).
        if mic_err.swap(false, Ordering::Relaxed) {
            mic_stream = None;
            next_mic_attempt = Instant::now() + MIC_RETRY_BACKOFF;
            emit_state(
                &app,
                "error",
                &pref.model,
                Some("Microphone disconnected — retrying…".into()),
                model_loaded,
            );
        }
        if mic_stream.is_none() && Instant::now() >= next_mic_attempt {
            match audio::open_default_mic(pcm_tx.clone(), mic_err.clone()) {
                Ok((stream, rate, ch)) => {
                    crate::log::line(format!("voice mic opened ({rate} Hz, {ch} ch)"));
                    mic_stream = Some(stream);
                    if !stop_after_enroll {
                        emit_state(&app, cascade.phase_name(), &pref.model, None, model_loaded);
                    }
                }
                Err(err) => {
                    next_mic_attempt = Instant::now() + MIC_RETRY_BACKOFF;
                    if let Some(sess) = enrollment.as_ref() {
                        let _ = app.emit("voice-enroll", sess.make_event("error", Some(err.clone()), None));
                    }
                    if !stop_after_enroll {
                        emit_state(&app, "error", &pref.model, Some(err), model_loaded);
                    }
                }
            }
        }

        // 4. Unload Whisper after idle timeout so RAM drops back to ~30 MB.
        if model_loaded
            && !decoder_busy
            && cascade.is_armed()
            && enrollment.is_none()
            && pref.idle_unload_mins > 0
            && last_decode_at.elapsed() >= Duration::from_secs(pref.idle_unload_mins as u64 * 60)
        {
            let _ = job_tx.try_send(DecodeJob::Unload);
            model_loaded = false;
        }

        // 5. Wait up to 30 ms for next 16 kHz audio frame.
        let Ok(frame) = pcm_rx.recv_timeout(Duration::from_millis(30)) else {
            continue;
        };

        let emit_level = level_meter.load(Ordering::Relaxed)
            || enrollment.is_some()
            || cascade.phase_name() == "listening";
        if emit_level && last_level_emit.elapsed() >= Duration::from_millis(50) {
            last_level_emit = Instant::now();
            let _ = app.emit("voice-level", VoiceLevelEvent { rms: rms(&frame) });
        }

        // Stage 1: Silero VAD (always on, 1 thread).
        vad.accept_waveform(&frame);
        while vad.front().is_some() {
            vad.pop();
        }
        let speaking = vad.detected();
        let now = Instant::now();

        // Enrollment mode intercepts audio while Settings -> Voice Personalize is active.
        if let Some(sess) = enrollment.as_mut() {
            match sess.step(&frame, speaking, now) {
                EnrollAction::None => {}
                EnrollAction::CaptureStarted(ev) => {
                    let _ = app.emit("voice-enroll", ev);
                }
                EnrollAction::EvaluateSample {
                    variant,
                    pcm,
                    analyzing_event,
                } => {
                    let _ = app.emit("voice-enroll", analyzing_event);
                    let trimmed = trim_silence(&pcm);
                    let (bpe_tokens, heard) = if let Some(rec) = probe_rec.as_ref() {
                        if !trimmed.is_empty() {
                            discover_bpe_tokens(rec, &valid_kws_tokens, &trimmed, variant)
                        } else {
                            (Vec::new(), String::new())
                        }
                    } else {
                        (Vec::new(), String::new())
                    };
                    let ev = sess.record_evaluated(variant, pcm, bpe_tokens, heard);
                    let complete = sess.is_complete();
                    let _ = app.emit("voice-enroll", ev);
                    if complete {
                        let saved = finish_enroll(
                            &app,
                            &mut enrollment,
                            &mut probe_rec,
                            &mut profile,
                            &mut acoustic_matcher,
                            &mut kws_stream,
                            pref.wake_sensitivity,
                        );
                        if saved && stop_after_enroll {
                            break;
                        }
                    }
                }
            }
            continue;
        }

        // Personalized MFCC-sDTW acoustic matcher runs alongside Zipformer KWS on voiced audio.
        if cascade.is_armed() && !last_kws_hit && !acoustic_matcher.is_empty() {
            let pre = cascade.preroll_tail(TARGET_SAMPLE_RATE / 4);
            if let Some((variant, sim)) =
                acoustic_matcher.push(&frame, speaking, &pre, pref.wake_sensitivity, now)
            {
                crate::log::line(format!(
                    "voice personalized acoustic wake hit: {} (sim={:.3})",
                    variant.display_name(),
                    sim
                ));
                kws.reset(&kws_stream);
                last_kws_hit = true;
            }
        }

        let actions = cascade.step(&frame, speaking, last_kws_hit, decoder_busy, now);
        last_kws_hit = false;

        for action in actions {
            match action {
                Action::FeedKws(samples) => {
                    kws_stream.accept_waveform(TARGET_SAMPLE_RATE as i32, &samples);
                    while kws.is_ready(&kws_stream) {
                        kws.decode(&kws_stream);
                    }
                    if let Some(res) = kws.get_result(&kws_stream) {
                        if !res.keyword.is_empty() {
                            crate::log::line(format!("voice wake hit: {}", res.keyword));
                            kws.reset(&kws_stream);
                            acoustic_matcher.mark_wake(now);
                            last_kws_hit = true;
                        }
                    }
                }
                Action::ResetKws => {
                    kws.reset(&kws_stream);
                }
                Action::WakeDetected => {
                    utt_seq += 1;
                    last_decode_at = Instant::now();
                    acoustic_matcher.mark_wake(now);
                    if !model_loaded && !decoder_busy {
                        decoder_busy = true;
                        let _ = job_tx.try_send(DecodeJob::Warm {
                            model_id: pref.model.clone(),
                            threads: pref.threads,
                        });
                    }
                    emit_state(&app, "listening", &pref.model, None, model_loaded);
                }
                Action::DecodePartial(audio) => {
                    if !decoder_busy {
                        decoder_busy = true;
                        let _ = job_tx.try_send(DecodeJob::Transcribe {
                            id: utt_seq,
                            audio,
                            is_final: false,
                            model_id: pref.model.clone(),
                            threads: pref.threads,
                        });
                    }
                }
                Action::DecodeFinal(audio) => {
                    decoder_busy = true;
                    emit_state(&app, "transcribing", &pref.model, None, model_loaded);
                    let _ = job_tx.send(DecodeJob::Transcribe {
                        id: utt_seq,
                        audio,
                        is_final: true,
                        model_id: pref.model.clone(),
                        threads: pref.threads,
                    });
                }
                Action::ListenTimeout => {
                    emit_state(&app, "armed", &pref.model, None, model_loaded);
                }
            }
        }
    }

    drop(mic_stream);
    let _ = job_tx.send(DecodeJob::Shutdown);
    let _ = decode_handle.join();
    if stop_after_enroll {
        if let Some(engine) = app.try_state::<VoiceEngine>() {
            engine.mark_worker_exited();
        }
        emit_state(&app, "off", &pref.model, None, false);
    }
}

// ── Tauri Commands ────────────────────────────────────────────────────────────

#[tauri::command]
pub fn voice_status(app: AppHandle, engine: State<VoiceEngine>) -> VoiceStatus {
    engine.status(&app)
}

#[tauri::command]
pub fn voice_list_models(app: AppHandle) -> Vec<VoiceModelInfo> {
    let roots = model_roots(&app);
    models::list_whisper_models(&roots)
}

#[tauri::command]
pub fn voice_set_enabled(
    app: AppHandle,
    shared: State<Shared>,
    engine: State<VoiceEngine>,
    enabled: bool,
) -> VoiceStatus {
    let updated = {
        let mut s = shared.settings.lock().unwrap();
        s.voice.enabled = enabled;
        let _ = crate::settings::save(&s);
        s.clone()
    };
    engine.apply(&app, &updated.voice);
    let _ = app.emit("settings-changed", updated);
    engine.status(&app)
}

#[tauri::command]
pub fn voice_set_model(
    app: AppHandle,
    shared: State<Shared>,
    engine: State<VoiceEngine>,
    model: String,
) -> VoiceStatus {
    let updated = {
        let mut s = shared.settings.lock().unwrap();
        s.voice.model = model;
        let _ = crate::settings::save(&s);
        s.clone()
    };
    engine.apply(&app, &updated.voice);
    let _ = app.emit("settings-changed", updated);
    engine.status(&app)
}

#[tauri::command]
pub fn voice_set_level_meter(engine: State<VoiceEngine>, enabled: bool) {
    engine.level_meter.store(enabled, Ordering::Relaxed);
}

#[tauri::command]
pub fn voice_profile_status() -> VoiceProfileStatus {
    load_profile()
        .map(|p| p.to_status())
        .unwrap_or_else(default_profile_status)
}

#[tauri::command]
pub fn voice_enroll_start(
    app: AppHandle,
    shared: State<Shared>,
    engine: State<VoiceEngine>,
) -> Result<VoiceEnrollEvent, String> {
    let pref = shared.settings.lock().unwrap().voice.clone();
    engine.start_enrollment(&app, &pref)?;
    let sess = EnrollmentSession::new(Instant::now());
    Ok(sess.make_event(
        "waiting",
        Some("Ready — call “Pepper” naturally".into()),
        None,
    ))
}

#[tauri::command]
pub fn voice_enroll_finish(engine: State<VoiceEngine>) {
    engine.finish_enrollment();
}

#[tauri::command]
pub fn voice_enroll_cancel(engine: State<VoiceEngine>) {
    engine.cancel_enrollment();
}

#[tauri::command]
pub fn voice_profile_reset(app: AppHandle, engine: State<VoiceEngine>) -> VoiceProfileStatus {
    let _ = delete_profile();
    engine.reload_profile();
    let status = default_profile_status();
    let _ = app.emit("voice-profile-changed", status.clone());
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// Benchmark / integration test: run explicitly with
    /// `cargo test voice_bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn voice_bench() {
        let roots = vec![(models::dev_models_root(), true)];
        let vad_path = find_vad_model(&roots).expect("silero_vad.onnx present");
        let kws_paths = find_kws_model(&roots).expect("kws models present");

        let vad = create_vad(&vad_path).expect("create vad");
        let kws = create_kws(&kws_paths).expect("create kws");
        let stream = kws.create_stream_with_keywords(&pipeline::format_keywords_line(0.5));

        // 10 s of synthetic noise through VAD+KWS
        let frames = (10 * TARGET_SAMPLE_RATE) / FRAME_SAMPLES;
        let frame = vec![0.01f32; FRAME_SAMPLES];
        let t0 = Instant::now();
        for _ in 0..frames {
            vad.accept_waveform(&frame);
            stream.accept_waveform(TARGET_SAMPLE_RATE as i32, &frame);
            while kws.is_ready(&stream) {
                kws.decode(&stream);
            }
        }
        println!(
            "VAD+KWS 10s audio processed in {:.1} ms ({:.2}% of 1 core)",
            t0.elapsed().as_secs_f64() * 1000.0,
            t0.elapsed().as_secs_f64() * 10.0
        );

        for model_id in ["tiny.en", "base.en", "small.en"] {
            let Some(wp) = find_whisper_model(&roots, model_id) else {
                println!("skip {model_id} (not present)");
                continue;
            };
            let t_load = Instant::now();
            let rec = create_whisper(&wp, 4).expect("create whisper");
            let load_ms = t_load.elapsed().as_millis();
            for secs in [2, 5, 10] {
                let pcm = vec![0.0f32; secs * TARGET_SAMPLE_RATE];
                let t_dec = Instant::now();
                let s = rec.create_stream();
                s.accept_waveform(TARGET_SAMPLE_RATE as i32, &pcm);
                rec.decode(&s);
                let _ = s.get_result();
                println!(
                    "whisper {model_id}: load={load_ms}ms, {secs}s decode={}ms",
                    t_dec.elapsed().as_millis()
                );
            }
        }

        // Optional end-to-end TTS WAV test if PEPPER_TEST_WAV is set.
        if let Ok(wav_path) = std::env::var("PEPPER_TEST_WAV") {
            let p = PathBuf::from(wav_path);
            let wave = sherpa_onnx::Wave::read(p.to_string_lossy().as_ref())
                .expect("read test wav");
            let mut rs = audio::DownmixResampler::new(wave.sample_rate() as u32, TARGET_SAMPLE_RATE as u32);
            let mut pcm = Vec::new();
            rs.process_interleaved(wave.samples(), 1, &mut pcm);
            println!("Resampled pcm len={} ({:.2}s)", pcm.len(), pcm.len() as f32 / 16000.0);

            let mut pcm_lead_trail = vec![0.0f32; 8000];
            pcm_lead_trail.extend_from_slice(&pcm);
            pcm_lead_trail.extend(std::iter::repeat_n(0.0f32, 16000));

            let ks = kws.create_stream_with_keywords(&pipeline::format_keywords_line(0.5));
            ks.accept_waveform(TARGET_SAMPLE_RATE as i32, &pcm_lead_trail);
            ks.input_finished();
            let mut woke = false;
            while kws.is_ready(&ks) {
                kws.decode(&ks);
                if let Some(r) = kws.get_result(&ks) {
                    if !r.keyword.is_empty() {
                        println!("KWS detected: {:?} @ {:?}", r.keyword, r.timestamps);
                        woke = true;
                        break;
                    }
                }
            }

            let mut padded = pcm.clone();
            padded.extend(std::iter::repeat_n(0.0f32, TARGET_SAMPLE_RATE / 2));
            for model_id in ["tiny.en", "base.en", "small.en"] {
                let wp = find_whisper_model(&roots, model_id).expect("model");
                let rec = create_whisper(&wp, 4).expect("create whisper");
                let s = rec.create_stream();
                s.accept_waveform(TARGET_SAMPLE_RATE as i32, &padded);
                rec.decode(&s);
                let raw = s.get_result().map(|r| r.text).unwrap_or_default();
                let txt = clean_transcript(&raw);
                println!("Whisper [{model_id}] raw={raw:?} clean={txt:?} (woke={woke})");
            }
        }
    }
}
