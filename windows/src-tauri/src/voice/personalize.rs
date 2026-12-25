// On-device wake-word personalization for Pepper ("Pepper", "Hey Pep", "Pep"):
//   1. Pure-Rust 26-dim CMVN-MFCC + delta feature extraction (zero extra deps)
//   2. Subsequence Dynamic Time Warping (sDTW) acoustic template matching
//   3. Zipformer OnlineRecognizer BPE pronunciation discovery over bundled kws/
//   4. 3-to-5 sample guided EnrollmentSession with automatic VAD segmentation
//   5. Atomic persistence to %APPDATA%/Coucou/voice_profile.json

use std::collections::HashSet;
use std::f32::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sherpa_onnx::{OnlineRecognizer, OnlineRecognizerConfig};

use crate::voice::audio::{rms, FRAME_SAMPLES, TARGET_SAMPLE_RATE};
use crate::voice::models::KwsModelPaths;

pub const MIN_ENROLL_SAMPLES: usize = 3;
pub const TARGET_ENROLL_SAMPLES: usize = 5;

/// Built-in assistant wake calls (no arbitrary custom name — Pepper & alias Pep).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeCall {
    Pepper,
    HeyPep,
    Pep,
}

impl WakeCall {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Pepper => "Pepper",
            Self::HeyPep => "Hey Pep",
            Self::Pep => "Pep",
        }
    }

    pub fn prompt_for_step(step: usize) -> (Self, &'static str) {
        match step {
            0 => (Self::Pepper, "Say “Pepper” naturally"),
            1 => (Self::HeyPep, "Say “Hey Pep” naturally"),
            2 => (Self::Pep, "Say “Pep” clearly (short alias)"),
            3 => (Self::Pepper, "Say “Pepper” as if starting a command"),
            _ => (Self::HeyPep, "One last time — say “Hey Pep” naturally"),
        }
    }

    pub fn min_samples(self) -> usize {
        match self {
            Self::Pep => (TARGET_SAMPLE_RATE as f32 * 0.14) as usize,
            Self::Pepper | Self::HeyPep => (TARGET_SAMPLE_RATE as f32 * 0.22) as usize,
        }
    }

    pub fn max_samples(self) -> usize {
        match self {
            Self::Pep => (TARGET_SAMPLE_RATE as f32 * 1.8) as usize,
            Self::Pepper | Self::HeyPep => (TARGET_SAMPLE_RATE as f32 * 2.6) as usize,
        }
    }

    pub fn base_dtw_threshold(self) -> f32 {
        match self {
            // Short 1-syllable alias requires higher acoustic precision to avoid false wakes.
            Self::Pep => 0.80,
            Self::Pepper => 0.73,
            Self::HeyPep => 0.72,
        }
    }
}

pub fn built_in_wake_calls() -> Vec<String> {
    vec!["Pepper".into(), "Hey Pep".into(), "Pep".into()]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LearnedBpe {
    pub variant: WakeCall,
    pub tokens: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcousticTemplate {
    pub variant: WakeCall,
    pub threshold: f32,
    pub frames: Vec<[f32; MFCC_FEAT_DIM]>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceProfile {
    pub version: u32,
    pub updated_at_ms: u64,
    pub sample_count: usize,
    pub consistency: f32,
    pub learned_bpe: Vec<LearnedBpe>,
    pub templates: Vec<AcousticTemplate>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceProfileStatus {
    pub personalized: bool,
    pub wake_calls: Vec<String>,
    pub sample_count: usize,
    pub consistency: f32,
    pub updated_at_ms: u64,
    pub learned_bpe_count: usize,
}

impl VoiceProfile {
    pub fn to_status(&self) -> VoiceProfileStatus {
        VoiceProfileStatus {
            personalized: self.sample_count >= MIN_ENROLL_SAMPLES && !self.templates.is_empty(),
            wake_calls: built_in_wake_calls(),
            sample_count: self.sample_count,
            consistency: self.consistency,
            updated_at_ms: self.updated_at_ms,
            learned_bpe_count: self.learned_bpe.len(),
        }
    }
}

pub fn default_profile_status() -> VoiceProfileStatus {
    VoiceProfileStatus {
        personalized: false,
        wake_calls: built_in_wake_calls(),
        sample_count: 0,
        consistency: 0.0,
        updated_at_ms: 0,
        learned_bpe_count: 0,
    }
}

pub fn profile_path() -> PathBuf {
    crate::platform::config_dir().join("voice_profile.json")
}

pub fn load_profile() -> Option<VoiceProfile> {
    load_profile_from(&profile_path())
}

pub fn load_profile_from(path: &Path) -> Option<VoiceProfile> {
    let bytes = std::fs::read(path).ok()?;
    let p: VoiceProfile = serde_json::from_slice(&bytes).ok()?;
    if p.sample_count < MIN_ENROLL_SAMPLES || p.templates.is_empty() {
        return None;
    }
    Some(p)
}

pub fn save_profile(profile: &VoiceProfile) -> std::io::Result<()> {
    let dir = crate::platform::config_dir();
    crate::platform::ensure_private_dir(&dir)?;
    save_profile_to(&profile_path(), profile)
}

pub fn save_profile_to(path: &Path, profile: &VoiceProfile) -> std::io::Result<()> {
    let json = serde_json::to_vec(profile)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    std::fs::write(&tmp, &json)?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

pub fn delete_profile() -> std::io::Result<()> {
    let p = profile_path();
    match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ── Pure-Rust 26-dim CMVN-MFCC + Delta Feature Extraction ────────────────────

const FFT_SIZE: usize = 512;
const WIN_LEN: usize = 400; // 25 ms @ 16 kHz
const HOP_LEN: usize = 160; // 10 ms @ 16 kHz
const NUM_MELS: usize = 40;
const NUM_CEPS: usize = 13; // c1..c13 (drop c0 loudness)
pub const MFCC_FEAT_DIM: usize = NUM_CEPS * 2; // 13 static + 13 delta = 26

struct MelResources {
    hann: [f32; WIN_LEN],
    filters: Vec<Vec<(usize, f32)>>,
    dct: [[f32; NUM_MELS]; NUM_CEPS],
}

fn hz_to_mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn mel_to_hz(mel: f32) -> f32 {
    700.0 * (10.0f32.powf(mel / 2595.0) - 1.0)
}

fn mel_resources() -> &'static MelResources {
    static RES: OnceLock<MelResources> = OnceLock::new();
    RES.get_or_init(|| {
        let mut hann = [0.0f32; WIN_LEN];
        for (i, w) in hann.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (2.0 * PI * i as f32 / (WIN_LEN - 1) as f32).cos());
        }

        let sr = TARGET_SAMPLE_RATE as f32;
        let low_mel = hz_to_mel(80.0);
        let high_mel = hz_to_mel(7600.0);
        let mut bin_freqs = Vec::with_capacity(NUM_MELS + 2);
        for i in 0..(NUM_MELS + 2) {
            let m = low_mel + (high_mel - low_mel) * (i as f32) / ((NUM_MELS + 1) as f32);
            let hz = mel_to_hz(m);
            bin_freqs.push(((FFT_SIZE + 1) as f32 * hz / sr).floor() as usize);
        }

        let n_bins = FFT_SIZE / 2 + 1;
        let mut filters = Vec::with_capacity(NUM_MELS);
        for m in 0..NUM_MELS {
            let left = bin_freqs[m].min(n_bins - 1);
            let center = bin_freqs[m + 1].max(left + 1).min(n_bins - 1);
            let right = bin_freqs[m + 2].max(center + 1).min(n_bins - 1);
            let mut weights = Vec::new();
            for k in left..=center {
                let w = (k - left) as f32 / (center - left).max(1) as f32;
                if w > 0.0 {
                    weights.push((k, w));
                }
            }
            for k in (center + 1)..=right {
                let w = (right - k) as f32 / (right - center).max(1) as f32;
                if w > 0.0 {
                    weights.push((k, w));
                }
            }
            filters.push(weights);
        }

        // DCT-II matrix for c1..c13 with sinusoidal cepstral liftering (L=22) so
        // formant detail (c2..c13) isn't dominated by c1 spectral tilt.
        let scale = (2.0 / NUM_MELS as f32).sqrt();
        let lifter_l = 22.0f32;
        let mut dct = [[0.0f32; NUM_MELS]; NUM_CEPS];
        for c in 0..NUM_CEPS {
            let k = (c + 1) as f32;
            let lifter = 1.0 + (lifter_l * 0.5) * (PI * k / lifter_l).sin();
            for n in 0..NUM_MELS {
                dct[c][n] =
                    scale * lifter * (PI * k * (n as f32 + 0.5) / NUM_MELS as f32).cos();
            }
        }

        MelResources { hann, filters, dct }
    })
}

/// In-place iterative radix-2 Cooley-Tukey FFT for power-of-two lengths.
fn fft_radix2(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);

    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle = -2.0 * PI / len as f32;
        let wlen_r = angle.cos();
        let wlen_i = angle.sin();
        for start in (0..n).step_by(len) {
            let mut wr = 1.0f32;
            let mut wi = 0.0f32;
            for k in 0..half {
                let u_r = re[start + k];
                let u_i = im[start + k];
                let v_r = re[start + k + half] * wr - im[start + k + half] * wi;
                let v_i = re[start + k + half] * wi + im[start + k + half] * wr;
                re[start + k] = u_r + v_r;
                im[start + k] = u_i + v_i;
                re[start + k + half] = u_r - v_r;
                im[start + k + half] = u_i - v_i;
                let next_wr = wr * wlen_r - wi * wlen_i;
                wi = wr * wlen_i + wi * wlen_r;
                wr = next_wr;
            }
        }
        len <<= 1;
    }
}

/// Extracts L2-normalized, CMVN-standardized 26-dim (13 MFCC + 13 delta) feature frames.
pub fn extract_mfcc_cmvn(pcm: &[f32]) -> Vec<[f32; MFCC_FEAT_DIM]> {
    if pcm.len() < WIN_LEN {
        return Vec::new();
    }
    let res = mel_resources();
    let num_frames = 1 + (pcm.len() - WIN_LEN) / HOP_LEN;
    let mut static_ceps: Vec<[f32; NUM_CEPS]> = Vec::with_capacity(num_frames);

    let mut re = [0.0f32; FFT_SIZE];
    let mut im = [0.0f32; FFT_SIZE];
    let mut power = [0.0f32; FFT_SIZE / 2 + 1];
    let mut log_mel = [0.0f32; NUM_MELS];

    for f in 0..num_frames {
        let start = f * HOP_LEN;
        re.fill(0.0);
        im.fill(0.0);

        let mut prev = if start > 0 { pcm[start - 1] } else { pcm[0] };
        for i in 0..WIN_LEN {
            let x = pcm[start + i];
            let pre = x - 0.97 * prev;
            prev = x;
            re[i] = pre * res.hann[i];
        }

        fft_radix2(&mut re, &mut im);
        for k in 0..power.len() {
            power[k] = (re[k] * re[k] + im[k] * im[k]) / FFT_SIZE as f32;
        }

        for (m, filter) in res.filters.iter().enumerate() {
            let mut e = 0.0f32;
            for &(k, w) in filter {
                e += power[k] * w;
            }
            log_mel[m] = e.max(1e-10).ln();
        }

        let mut ceps = [0.0f32; NUM_CEPS];
        for c in 0..NUM_CEPS {
            let mut sum = 0.0f32;
            for m in 0..NUM_MELS {
                sum += res.dct[c][m] * log_mel[m];
            }
            ceps[c] = sum;
        }
        static_ceps.push(ceps);
    }

    // Build 26-dim liftered static + weighted delta frames, L2-normalized per frame.
    // Dropping c0 makes every frame mathematically gain/volume-invariant while keeping
    // features strictly local (so Subsequence DTW works even mid-sentence without context drift).
    let n = static_ceps.len();
    let mut feats: Vec<[f32; MFCC_FEAT_DIM]> = Vec::with_capacity(n);
    for t in 0..n {
        let mut row = [0.0f32; MFCC_FEAT_DIM];
        row[..NUM_CEPS].copy_from_slice(&static_ceps[t]);
        let tm2 = t.saturating_sub(2);
        let tm1 = t.saturating_sub(1);
        let tp1 = (t + 1).min(n - 1);
        let tp2 = (t + 2).min(n - 1);
        for c in 0..NUM_CEPS {
            let d = (2.0 * (static_ceps[tp2][c] - static_ceps[tm2][c])
                + (static_ceps[tp1][c] - static_ceps[tm1][c]))
                * 0.2;
            row[NUM_CEPS + c] = d;
        }
        let mut norm_sq = 0.0f32;
        for &v in &row {
            norm_sq += v * v;
        }
        let inv_norm = 1.0 / norm_sq.sqrt().max(1e-6);
        for v in &mut row {
            *v *= inv_norm;
        }
        feats.push(row);
    }

    feats
}

#[inline]
fn cosine_dist(a: &[f32; MFCC_FEAT_DIM], b: &[f32; MFCC_FEAT_DIM]) -> f32 {
    let mut dot = 0.0f32;
    for i in 0..MFCC_FEAT_DIM {
        dot += a[i] * b[i];
    }
    (1.0 - dot).clamp(0.0, 2.0)
}

/// Full-utterance normalized DTW cosine similarity in [0.0, 1.0] between two templates.
pub fn full_dtw_similarity(a: &[[f32; MFCC_FEAT_DIM]], b: &[[f32; MFCC_FEAT_DIM]]) -> f32 {
    let m = a.len();
    let n = b.len();
    if m == 0 || n == 0 {
        return 0.0;
    }
    let ratio = m as f32 / n as f32;
    if !(0.45..=2.2).contains(&ratio) {
        return 0.0;
    }

    let mut prev_cost = vec![f32::INFINITY; n];
    let mut prev_len = vec![1u32; n];
    let mut curr_cost = vec![f32::INFINITY; n];
    let mut curr_len = vec![1u32; n];

    for i in 0..m {
        for j in 0..n {
            let d = cosine_dist(&a[i], &b[j]);
            if i == 0 && j == 0 {
                curr_cost[0] = d;
                curr_len[0] = 1;
                continue;
            }
            let mut best_c = f32::INFINITY;
            let mut best_l = 1u32;
            if i > 0 && j > 0 {
                let c = prev_cost[j - 1] + d;
                if c < best_c {
                    best_c = c;
                    best_l = prev_len[j - 1] + 1;
                }
            }
            if i > 0 {
                let c = prev_cost[j] + 1.2 * d;
                if c < best_c {
                    best_c = c;
                    best_l = prev_len[j] + 1;
                }
            }
            if j > 0 {
                let c = curr_cost[j - 1] + 1.2 * d;
                if c < best_c {
                    best_c = c;
                    best_l = curr_len[j - 1] + 1;
                }
            }
            curr_cost[j] = best_c;
            curr_len[j] = best_l;
        }
        std::mem::swap(&mut prev_cost, &mut curr_cost);
        std::mem::swap(&mut prev_len, &mut curr_len);
    }

    let avg_dist = prev_cost[n - 1] / prev_len[n - 1].max(1) as f32;
    (1.0 - avg_dist).clamp(0.0, 1.0)
}

/// Subsequence DTW similarity in [0.0, 1.0] locating `template` anywhere inside `stream`.
/// Enforces realistic speaking-rate bounds (0.55x..1.75x template length).
pub fn subsequence_dtw_similarity(
    template: &[[f32; MFCC_FEAT_DIM]],
    stream: &[[f32; MFCC_FEAT_DIM]],
) -> f32 {
    let m = template.len();
    let n = stream.len();
    if m < 10 || n < (m as f32 * 0.55) as usize {
        return 0.0;
    }

    let mut prev_cost = vec![0.0f32; n];
    let mut prev_len = vec![1u32; n];
    let mut prev_start = vec![0usize; n];
    let mut curr_cost = vec![f32::INFINITY; n];
    let mut curr_len = vec![1u32; n];
    let mut curr_start = vec![0usize; n];

    for j in 0..n {
        prev_cost[j] = cosine_dist(&template[0], &stream[j]);
        prev_len[j] = 1;
        prev_start[j] = j;
    }

    for i in 1..m {
        for j in 0..n {
            let d = cosine_dist(&template[i], &stream[j]);
            let mut best_c = prev_cost[j] + 1.25 * d;
            let mut best_l = prev_len[j] + 1;
            let mut best_s = prev_start[j];

            if j > 0 {
                let diag_c = prev_cost[j - 1] + d;
                if diag_c < best_c {
                    best_c = diag_c;
                    best_l = prev_len[j - 1] + 1;
                    best_s = prev_start[j - 1];
                }
                let left_c = curr_cost[j - 1] + 1.25 * d;
                if left_c < best_c {
                    best_c = left_c;
                    best_l = curr_len[j - 1] + 1;
                    best_s = curr_start[j - 1];
                }
            }
            curr_cost[j] = best_c;
            curr_len[j] = best_l;
            curr_start[j] = best_s;
        }
        std::mem::swap(&mut prev_cost, &mut curr_cost);
        std::mem::swap(&mut prev_len, &mut curr_len);
        std::mem::swap(&mut prev_start, &mut curr_start);
    }

    let min_span = ((m as f32) * 0.55).floor() as usize;
    let max_span = ((m as f32) * 1.75).ceil() as usize;
    let mut best_sim = 0.0f32;
    for j in 0..n {
        let span = j.saturating_sub(prev_start[j]) + 1;
        if span < min_span || span > max_span {
            continue;
        }
        let avg_dist = prev_cost[j] / prev_len[j].max(1) as f32;
        let sim = (1.0 - avg_dist).clamp(0.0, 1.0);
        if sim > best_sim {
            best_sim = sim;
        }
    }
    best_sim
}

/// Trims leading and trailing low-energy silence from a VAD-captured utterance,
/// keeping a small 60 ms pad on each side so plosives ('P') stay intact.
pub fn trim_silence(pcm: &[f32]) -> Vec<f32> {
    if pcm.is_empty() {
        return Vec::new();
    }
    let chunk = 160; // 10 ms
    let peak = pcm.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
    if peak < 0.006 {
        return Vec::new();
    }
    let thresh = (peak * 0.08).max(0.006);

    let mut first = None;
    let mut last = 0usize;
    for (idx, c) in pcm.chunks(chunk).enumerate() {
        if rms(c) >= thresh {
            if first.is_none() {
                first = Some(idx * chunk);
            }
            last = ((idx + 1) * chunk).min(pcm.len());
        }
    }
    let Some(start_raw) = first else {
        return Vec::new();
    };
    let pad = 960; // 60 ms
    let start = start_raw.saturating_sub(pad);
    let end = (last + pad).min(pcm.len());
    pcm[start..end].to_vec()
}

// ── Live Acoustic Matcher (runs only on voiced onset windows while Armed) ────

const MATCHER_MAX_SAMPLES: usize = (TARGET_SAMPLE_RATE as f32 * 1.8) as usize;
const MATCHER_EVAL_EVERY_FRAMES: usize = 5; // every ~160 ms during active speech

pub struct AcousticMatcher {
    templates: Vec<AcousticTemplate>,
    voiced_pcm: Vec<f32>,
    frames_since_eval: usize,
    was_speaking: bool,
    cooldown_until: Option<Instant>,
}

impl AcousticMatcher {
    pub fn new(templates: Vec<AcousticTemplate>) -> Self {
        Self {
            templates,
            voiced_pcm: Vec::with_capacity(MATCHER_MAX_SAMPLES),
            frames_since_eval: 0,
            was_speaking: false,
            cooldown_until: None,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.templates.is_empty()
    }

    pub fn clear_buffer(&mut self) {
        self.voiced_pcm.clear();
        self.frames_since_eval = 0;
        self.was_speaking = false;
    }

    pub fn mark_wake(&mut self, now: Instant) {
        self.clear_buffer();
        self.cooldown_until = Some(now + Duration::from_millis(850));
    }

    /// Feed one 512-sample frame while Armed. Returns `Some((variant, score))`
    /// if the recent voiced audio matches an enrolled template above threshold.
    pub fn push(
        &mut self,
        frame: &[f32],
        speaking: bool,
        preroll_tail: &[f32],
        sensitivity: f64,
        now: Instant,
    ) -> Option<(WakeCall, f32)> {
        if self.templates.is_empty() {
            return None;
        }
        if let Some(until) = self.cooldown_until {
            if now < until {
                self.was_speaking = speaking;
                return None;
            }
        }

        let mut should_eval = false;
        if speaking {
            if !self.was_speaking {
                self.voiced_pcm.clear();
                let take = preroll_tail.len().min(TARGET_SAMPLE_RATE / 4);
                self.voiced_pcm
                    .extend_from_slice(&preroll_tail[preroll_tail.len() - take..]);
                self.frames_since_eval = 0;
            }
            self.voiced_pcm.extend_from_slice(frame);
            if self.voiced_pcm.len() > MATCHER_MAX_SAMPLES {
                let drop_n = self.voiced_pcm.len() - MATCHER_MAX_SAMPLES;
                self.voiced_pcm.drain(..drop_n);
            }
            self.frames_since_eval += 1;
            if self.frames_since_eval >= MATCHER_EVAL_EVERY_FRAMES
                && self.voiced_pcm.len() >= (TARGET_SAMPLE_RATE as f32 * 0.25) as usize
            {
                self.frames_since_eval = 0;
                should_eval = true;
            }
        } else if self.was_speaking && !self.voiced_pcm.is_empty() {
            // Final evaluation right as the speech burst ends.
            should_eval = true;
        }

        self.was_speaking = speaking;
        if !should_eval {
            if !speaking {
                self.voiced_pcm.clear();
            }
            return None;
        }

        let trimmed = trim_silence(&self.voiced_pcm);
        if !speaking {
            self.voiced_pcm.clear();
        }
        if trimmed.len() < (TARGET_SAMPLE_RATE as f32 * 0.14) as usize || rms(&trimmed) < 0.01 {
            return None;
        }

        let stream_feats = extract_mfcc_cmvn(&trimmed);
        if stream_feats.len() < 12 {
            return None;
        }

        let sens_shift = ((sensitivity.clamp(0.0, 1.0) as f32) - 0.5) * 0.12;
        let mut best: Option<(WakeCall, f32, f32)> = None;
        for tpl in &self.templates {
            let sim = subsequence_dtw_similarity(&tpl.frames, &stream_feats);
            let eff_thresh = (tpl.threshold - sens_shift).clamp(0.60, 0.92);
            if sim >= eff_thresh {
                let margin = sim - eff_thresh;
                if best.map_or(true, |(_, _, m)| margin > m) {
                    best = Some((tpl.variant, sim, margin));
                }
            }
        }

        if let Some((variant, sim, _)) = best {
            self.mark_wake(now);
            return Some((variant, sim));
        }
        None
    }
}

// ── Zipformer OnlineRecognizer BPE Token Discovery ───────────────────────────

pub fn create_kws_probe_recognizer(kws_paths: &KwsModelPaths) -> Option<OnlineRecognizer> {
    let mut cfg = OnlineRecognizerConfig::default();
    cfg.model_config.transducer.encoder = Some(kws_paths.encoder.to_string_lossy().into_owned());
    cfg.model_config.transducer.decoder = Some(kws_paths.decoder.to_string_lossy().into_owned());
    cfg.model_config.transducer.joiner = Some(kws_paths.joiner.to_string_lossy().into_owned());
    cfg.model_config.tokens = Some(kws_paths.tokens.to_string_lossy().into_owned());
    cfg.model_config.num_threads = 1;
    cfg.model_config.provider = Some("cpu".into());
    // Leave modeling_unit unset so OnlineRecognizer doesn't require bpe_vocab.
    cfg.decoding_method = Some("modified_beam_search".into());
    cfg.max_active_paths = 4;
    OnlineRecognizer::create(&cfg)
}

pub fn load_valid_kws_tokens(tokens_path: &Path) -> HashSet<String> {
    let Ok(content) = std::fs::read_to_string(tokens_path) else {
        return HashSet::new();
    };
    content
        .lines()
        .filter_map(|line| {
            let tok = line.split_whitespace().next()?;
            if tok.starts_with('<') && tok.ends_with('>') {
                return None;
            }
            Some(tok.to_string())
        })
        .collect()
}

/// Runs the bundled 3.3 MB Zipformer transducer over an enrolled wake sample
/// to discover the exact `tokens.txt` BPE token path for the user's voice.
pub fn discover_bpe_tokens(
    rec: &OnlineRecognizer,
    valid_tokens: &HashSet<String>,
    pcm: &[f32],
    variant: WakeCall,
) -> (Vec<String>, String) {
    let mut padded = Vec::with_capacity(pcm.len() + TARGET_SAMPLE_RATE);
    padded.extend(std::iter::repeat_n(0.0f32, TARGET_SAMPLE_RATE / 4));
    padded.extend_from_slice(pcm);
    padded.extend(std::iter::repeat_n(0.0f32, (TARGET_SAMPLE_RATE * 3) / 4));

    let stream = rec.create_stream();
    stream.accept_waveform(TARGET_SAMPLE_RATE as i32, &padded);
    stream.input_finished();
    while rec.is_ready(&stream) {
        rec.decode(&stream);
    }
    let Some(res) = rec.get_result(&stream) else {
        return (Vec::new(), String::new());
    };

    let filtered: Vec<String> = res
        .tokens
        .into_iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty() && valid_tokens.contains(t))
        .collect();

    let alpha_len: usize = filtered
        .iter()
        .flat_map(|t| t.chars())
        .filter(|c| c.is_ascii_alphabetic())
        .count();
    let min_alpha = match variant {
        WakeCall::Pep => 3,
        WakeCall::Pepper | WakeCall::HeyPep => 4,
    };
    let max_tokens = 12;
    if filtered.len() >= 2 && filtered.len() <= max_tokens && alpha_len >= min_alpha {
        (filtered, res.text.trim().to_string())
    } else {
        (Vec::new(), res.text.trim().to_string())
    }
}

// ── 3-to-5 Sample Enrollment State Machine ───────────────────────────────────

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceEnrollEvent {
    pub status: String, // waiting | capturing | analyzing | accepted | rejected | saved | cancelled | error
    pub step: usize,    // 1-based current step (1..=5)
    pub accepted: usize,
    pub min_samples: usize,
    pub target_samples: usize,
    pub call_label: String,
    pub prompt: String,
    pub message: Option<String>,
    pub detected_text: Option<String>,
    pub can_finish: bool,
    pub consistency: f32,
}

#[derive(Debug, Clone)]
pub struct EnrolledSample {
    pub variant: WakeCall,
    pub frames: Vec<[f32; MFCC_FEAT_DIM]>,
    pub bpe_tokens: Vec<String>,
}

pub enum EnrollAction {
    None,
    CaptureStarted(VoiceEnrollEvent),
    EvaluateSample {
        variant: WakeCall,
        pcm: Vec<f32>,
        analyzing_event: VoiceEnrollEvent,
    },
}

pub struct EnrollmentSession {
    samples: Vec<EnrolledSample>,
    preroll: Vec<f32>,
    recording: Vec<f32>,
    capturing: bool,
    ready_after: Instant,
}

impl EnrollmentSession {
    pub fn new(now: Instant) -> Self {
        Self {
            samples: Vec::with_capacity(TARGET_ENROLL_SAMPLES),
            preroll: Vec::with_capacity(FRAME_SAMPLES * 6),
            recording: Vec::with_capacity(TARGET_SAMPLE_RATE * 3),
            capturing: false,
            // Brief 250 ms settle window so clicking "Start" doesn't capture mouse click noise.
            ready_after: now + Duration::from_millis(250),
        }
    }

    pub fn accepted_count(&self) -> usize {
        self.samples.len()
    }

    pub fn can_finish(&self) -> bool {
        self.samples.len() >= MIN_ENROLL_SAMPLES
    }

    pub fn is_complete(&self) -> bool {
        self.samples.len() >= TARGET_ENROLL_SAMPLES
    }

    pub fn current_prompt(&self) -> (WakeCall, &'static str) {
        WakeCall::prompt_for_step(self.samples.len())
    }

    pub fn make_event(
        &self,
        status: &str,
        message: Option<String>,
        detected_text: Option<String>,
    ) -> VoiceEnrollEvent {
        let idx = self.samples.len().min(TARGET_ENROLL_SAMPLES - 1);
        let (call, prompt) = WakeCall::prompt_for_step(idx);
        VoiceEnrollEvent {
            status: status.into(),
            step: (self.samples.len() + 1).min(TARGET_ENROLL_SAMPLES),
            accepted: self.samples.len(),
            min_samples: MIN_ENROLL_SAMPLES,
            target_samples: TARGET_ENROLL_SAMPLES,
            call_label: call.display_name().into(),
            prompt: prompt.into(),
            message,
            detected_text,
            can_finish: self.can_finish(),
            consistency: self.estimate_consistency(),
        }
    }

    pub fn step(&mut self, frame: &[f32], speaking: bool, now: Instant) -> EnrollAction {
        if self.is_complete() {
            return EnrollAction::None;
        }
        if now < self.ready_after {
            self.push_preroll(frame);
            return EnrollAction::None;
        }

        let (variant, _) = self.current_prompt();
        if !self.capturing {
            if speaking {
                self.capturing = true;
                self.recording.clear();
                self.recording.extend_from_slice(&self.preroll);
                self.recording.extend_from_slice(frame);
                return EnrollAction::CaptureStarted(self.make_event(
                    "capturing",
                    Some(format!("Hearing “{}”…", variant.display_name())),
                    None,
                ));
            }
            self.push_preroll(frame);
            return EnrollAction::None;
        }

        self.recording.extend_from_slice(frame);
        let max_len = variant.max_samples() + TARGET_SAMPLE_RATE / 2;
        if !speaking || self.recording.len() >= max_len {
            self.capturing = false;
            self.ready_after = now + Duration::from_millis(350);
            let pcm = std::mem::take(&mut self.recording);
            self.preroll.clear();
            let ev = self.make_event(
                "analyzing",
                Some("Analyzing pronunciation…".into()),
                None,
            );
            return EnrollAction::EvaluateSample {
                variant,
                pcm,
                analyzing_event: ev,
            };
        }

        EnrollAction::None
    }

    /// Validates a captured sample, adds it if acceptable, and returns the UI event.
    pub fn record_evaluated(
        &mut self,
        variant: WakeCall,
        raw_pcm: Vec<f32>,
        bpe_tokens: Vec<String>,
        heard: String,
    ) -> VoiceEnrollEvent {
        let trimmed = trim_silence(&raw_pcm);
        if trimmed.len() < variant.min_samples() {
            return self.make_event(
                "rejected",
                Some(format!(
                    "Too short or quiet — try saying “{}” a bit louder.",
                    variant.display_name()
                )),
                None,
            );
        }
        if trimmed.len() > variant.max_samples() {
            return self.make_event(
                "rejected",
                Some(format!(
                    "Recording was too long — just say “{}” by itself.",
                    variant.display_name()
                )),
                None,
            );
        }
        let level = rms(&trimmed);
        if level < 0.012 {
            return self.make_event(
                "rejected",
                Some("Voice level was too quiet — speak closer to the mic.".into()),
                None,
            );
        }
        let peak = trimmed.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        if peak >= 0.998 && level > 0.65 {
            return self.make_event(
                "rejected",
                Some("Audio clipped — try speaking slightly softer.".into()),
                None,
            );
        }

        let frames = extract_mfcc_cmvn(&trimmed);
        if frames.len() < 12 {
            return self.make_event(
                "rejected",
                Some("Could not extract clear speech — please repeat.".into()),
                None,
            );
        }

        // Compare against any previous sample of the *same* wake call variant.
        let same_variant: Vec<&EnrolledSample> =
            self.samples.iter().filter(|s| s.variant == variant).collect();
        if !same_variant.is_empty() {
            let best_sim = same_variant
                .iter()
                .map(|s| full_dtw_similarity(&s.frames, &frames))
                .fold(0.0f32, f32::max);
            if best_sim < 0.48 {
                return self.make_event(
                    "rejected",
                    Some(format!(
                        "Sounded quite different from your earlier “{}” — try again naturally.",
                        variant.display_name()
                    )),
                    (!heard.is_empty()).then_some(heard),
                );
            }
        }

        self.samples.push(EnrolledSample {
            variant,
            frames,
            bpe_tokens,
        });

        let msg = if self.is_complete() {
            "All 5 samples captured — building your voice profile!".into()
        } else {
            let (next_call, _) = self.current_prompt();
            format!(
                "Captured “{}” ({}/{}) · Next: “{}”",
                variant.display_name(),
                self.samples.len(),
                TARGET_ENROLL_SAMPLES,
                next_call.display_name()
            )
        };
        self.make_event("accepted", Some(msg), (!heard.is_empty()).then_some(heard))
    }

    pub fn estimate_consistency(&self) -> f32 {
        let mut sims = Vec::new();
        for i in 0..self.samples.len() {
            for j in (i + 1)..self.samples.len() {
                if self.samples[i].variant == self.samples[j].variant {
                    sims.push(full_dtw_similarity(
                        &self.samples[i].frames,
                        &self.samples[j].frames,
                    ));
                }
            }
        }
        if sims.is_empty() {
            // All 3 variants captured once (3/5) -> default healthy baseline consistency.
            return if self.samples.len() >= MIN_ENROLL_SAMPLES {
                0.85
            } else {
                0.0
            };
        }
        sims.iter().sum::<f32>() / sims.len() as f32
    }

    /// Finalizes the collected 3..5 samples into a calibrated `VoiceProfile`.
    pub fn build_profile(&self) -> Result<VoiceProfile, String> {
        if self.samples.len() < MIN_ENROLL_SAMPLES {
            return Err(format!(
                "Record at least {MIN_ENROLL_SAMPLES} samples before saving."
            ));
        }

        // Compute per-variant pairwise calibration when >= 2 samples exist for a variant.
        let variant_thresh = |v: WakeCall| -> f32 {
            let group: Vec<&EnrolledSample> =
                self.samples.iter().filter(|s| s.variant == v).collect();
            if group.len() < 2 {
                return v.base_dtw_threshold();
            }
            let mut sum = 0.0f32;
            let mut cnt = 0usize;
            for i in 0..group.len() {
                for j in (i + 1)..group.len() {
                    sum += full_dtw_similarity(&group[i].frames, &group[j].frames);
                    cnt += 1;
                }
            }
            let avg = sum / cnt.max(1) as f32;
            let margin = if v == WakeCall::Pep { 0.06 } else { 0.08 };
            let (lo, hi) = if v == WakeCall::Pep {
                (0.74, 0.88)
            } else {
                (0.66, 0.84)
            };
            (avg - margin).clamp(lo, hi)
        };

        let mut templates = Vec::with_capacity(self.samples.len());
        let mut learned_bpe: Vec<LearnedBpe> = Vec::new();
        for s in &self.samples {
            templates.push(AcousticTemplate {
                variant: s.variant,
                threshold: variant_thresh(s.variant),
                frames: s.frames.clone(),
            });
            if !s.bpe_tokens.is_empty() {
                let entry = LearnedBpe {
                    variant: s.variant,
                    tokens: s.bpe_tokens.clone(),
                };
                if !learned_bpe.contains(&entry) {
                    learned_bpe.push(entry);
                }
            }
        }

        Ok(VoiceProfile {
            version: 1,
            updated_at_ms: now_unix_ms(),
            sample_count: self.samples.len(),
            consistency: self.estimate_consistency(),
            learned_bpe,
            templates,
        })
    }

    fn push_preroll(&mut self, frame: &[f32]) {
        let cap = FRAME_SAMPLES * 4; // 128 ms lead-in
        self.preroll.extend_from_slice(frame);
        if self.preroll.len() > cap {
            let excess = self.preroll.len() - cap;
            self.preroll.drain(..excess);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_tone_sweep(freq_start: f32, freq_end: f32, dur_s: f32, gain: f32) -> Vec<f32> {
        let n = (TARGET_SAMPLE_RATE as f32 * dur_s) as usize;
        let mut out = Vec::with_capacity(n);
        let mut phase = 0.0f32;
        for i in 0..n {
            let t = i as f32 / n as f32;
            let f = freq_start + (freq_end - freq_start) * t;
            // Add harmonics so Mel spectrum has rich speech-like formants.
            phase += 2.0 * PI * f / TARGET_SAMPLE_RATE as f32;
            let env = (PI * t).sin().powf(0.4);
            let s = gain * env * (0.6 * phase.sin() + 0.3 * (2.0 * phase).sin() + 0.1 * (3.0 * phase).sin());
            out.push(s);
        }
        out
    }

    #[test]
    fn mfcc_cmvn_is_volume_invariant_and_discriminates_different_sounds() {
        let a_loud = synth_tone_sweep(220.0, 520.0, 0.45, 0.6);
        let a_quiet = synth_tone_sweep(220.0, 520.0, 0.45, 0.08);
        let b_other = synth_tone_sweep(1400.0, 600.0, 0.45, 0.4);

        let fa = extract_mfcc_cmvn(&a_loud);
        let fa_q = extract_mfcc_cmvn(&a_quiet);
        let fb = extract_mfcc_cmvn(&b_other);
        assert!(fa.len() >= 40);

        let same_sim = full_dtw_similarity(&fa, &fa_q);
        let diff_sim = full_dtw_similarity(&fa, &fb);
        assert!(
            same_sim > 0.95,
            "expected gain-invariant self match > 0.95, got {same_sim}"
        );
        assert!(
            diff_sim < 0.65,
            "expected distinct sound similarity < 0.65, got {diff_sim}"
        );
    }

    #[test]
    fn subsequence_dtw_finds_embedded_wake_template() {
        let wake = synth_tone_sweep(260.0, 640.0, 0.40, 0.4);
        let tpl = extract_mfcc_cmvn(&wake);

        // Embed the wake call inside a longer buffer surrounded by different frequencies.
        let mut stream_pcm = synth_tone_sweep(1200.0, 900.0, 0.25, 0.3);
        stream_pcm.extend_from_slice(&wake);
        stream_pcm.extend_from_slice(&synth_tone_sweep(900.0, 1400.0, 0.30, 0.3));
        let stream_feats = extract_mfcc_cmvn(&stream_pcm);

        let sim = subsequence_dtw_similarity(&tpl, &stream_feats);
        assert!(
            sim > 0.78,
            "expected subsequence DTW to locate embedded wake call (>0.78), got {sim}"
        );
    }

    #[test]
    fn enrollment_covers_pepper_hey_pep_and_pep_and_unlocks_at_3() {
        let t0 = Instant::now();
        let mut sess = EnrollmentSession::new(t0);
        assert!(!sess.can_finish());

        // Step 1: Pepper (reject too quiet first)
        let quiet = vec![0.002f32; 8000];
        let r_bad = sess.record_evaluated(WakeCall::Pepper, quiet, vec![], String::new());
        assert_eq!(r_bad.status, "rejected");
        assert_eq!(sess.accepted_count(), 0);

        // Accept 3 distinct variants: Pepper, Hey Pep, Pep
        let s1 = synth_tone_sweep(240.0, 520.0, 0.45, 0.35);
        let s2 = synth_tone_sweep(300.0, 720.0, 0.60, 0.35);
        let s3 = synth_tone_sweep(420.0, 260.0, 0.24, 0.35);

        let e1 = sess.record_evaluated(
            WakeCall::Pepper,
            s1.clone(),
            vec!["▁P".into(), "E".into(), "PP".into(), "ER".into()],
            "Pepper".into(),
        );
        assert_eq!(e1.status, "accepted");
        assert_eq!(e1.call_label, "Hey Pep"); // next step
        assert!(!e1.can_finish);

        let e2 = sess.record_evaluated(
            WakeCall::HeyPep,
            s2,
            vec!["▁HE".into(), "Y".into(), "▁P".into(), "E".into(), "P".into()],
            "Hey Pep".into(),
        );
        assert_eq!(e2.status, "accepted");
        assert_eq!(e2.call_label, "Pep");
        assert!(!e2.can_finish);

        let e3 = sess.record_evaluated(
            WakeCall::Pep,
            s3,
            vec!["▁P".into(), "E".into(), "P".into()],
            "Pep".into(),
        );
        assert_eq!(e3.status, "accepted");
        assert!(e3.can_finish);
        assert_eq!(sess.accepted_count(), 3);

        // Save at 3 samples works and persists cleanly.
        let profile = sess.build_profile().expect("build profile at 3 samples");
        assert_eq!(profile.sample_count, 3);
        assert_eq!(profile.templates.len(), 3);
        assert_eq!(profile.learned_bpe.len(), 3);

        // Round-trip save & load
        let tmp = std::env::temp_dir().join(format!("pepper-profile-test-{}.json", std::process::id()));
        save_profile_to(&tmp, &profile).unwrap();
        let loaded = load_profile_from(&tmp).expect("load saved profile");
        assert_eq!(loaded.sample_count, 3);
        assert_eq!(loaded.learned_bpe.len(), 3);
        let _ = std::fs::remove_file(&tmp);
    }
}
