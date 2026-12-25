// Pure, unit-testable 3-stage voice cascade state machine:
//   Armed (VAD gate -> KWS "PEPPER")
//     -> Listening (record + throttled partial decode)
//     -> Transcribing (final decode, then back to Armed).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::voice::audio::TARGET_SAMPLE_RATE;
use crate::voice::personalize::{LearnedBpe, WakeCall};

/// Ring buffer holding the last 2 seconds of 16 kHz audio for wake-word pre-roll.
pub const PREROLL_SAMPLES: usize = TARGET_SAMPLE_RATE * 2;
/// How much pre-roll audio to send to KWS right when VAD begins detecting speech.
pub const KWS_PREROLL_SAMPLES: usize = TARGET_SAMPLE_RATE / 2;
/// Seed 250 ms of recent audio into the utterance on wake so continuous commands
/// ("Pepper what time is it") never clip the first syllable behind KWS lookahead.
pub const WAKE_UTTERANCE_PREROLL: usize = TARGET_SAMPLE_RATE / 4;
/// Feed ~640 ms (20 × 32 ms frames) of trailing audio into Zipformer KWS after VAD
/// drops to silence so standalone "Pepper" / "Hey Pep" / "Pep" calls flush lookahead.
pub const KWS_TAIL_FRAMES: usize = 20;
/// Reset KWS stream after ~1.5 s (48 × 32 ms frames) of continuous silence.
pub const KWS_RESET_FRAMES: usize = 48;
/// End utterance after 700 ms of VAD silence (after speech has started).
pub const SILENCE_END: Duration = Duration::from_millis(700);
/// Hard cap on a single utterance length.
pub const MAX_UTTERANCE_SAMPLES: usize = TARGET_SAMPLE_RATE * 15;
/// Cancel listening if user never starts speaking after waking Pepper.
pub const NO_SPEECH_TIMEOUT: Duration = Duration::from_secs(4);
/// Minimum speech duration worth sending to Whisper.
pub const MIN_SPEECH_SAMPLES: usize = (TARGET_SAMPLE_RATE as f32 * 0.3) as usize;
/// Interval between live partial decodes while the user is still speaking.
pub const PARTIAL_INTERVAL: Duration = Duration::from_millis(800);

/// Ring buffer for recent mono PCM samples.
#[derive(Debug, Clone)]
pub struct PreRoll {
    cap: usize,
    buf: VecDeque<f32>,
}

impl PreRoll {
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            buf: VecDeque::with_capacity(cap),
        }
    }

    pub fn push(&mut self, samples: &[f32]) {
        if samples.len() >= self.cap {
            self.buf.clear();
            let start = samples.len() - self.cap;
            self.buf.extend(&samples[start..]);
            return;
        }
        let overflow = (self.buf.len() + samples.len()).saturating_sub(self.cap);
        for _ in 0..overflow {
            self.buf.pop_front();
        }
        self.buf.extend(samples);
    }

    pub fn tail(&self, max_samples: usize) -> Vec<f32> {
        let len = self.buf.len();
        let skip = len.saturating_sub(max_samples);
        self.buf.iter().skip(skip).copied().collect()
    }
}

/// Maps UI wake sensitivity [0.0..1.0] to sherpa-onnx KWS `(boost, threshold)`.
/// Higher sensitivity = higher boost, lower threshold.
pub fn sensitivity_to_kws(sensitivity: f64) -> (f32, f32) {
    let s = sensitivity.clamp(0.0, 1.0) as f32;
    let boost = 1.0 + s * 1.0; // 1.0 .. 2.0 (1.5 at 0.5)
    let threshold = 0.30 - s * 0.25; // 0.30 .. 0.05 (0.175 at 0.5)
    (boost, threshold)
}

/// Builds the multi-line keywords string passed to `KeywordSpotter::create_stream_with_keywords`,
/// covering built-in assistant calls ("Pepper", "Hey Pep", "Pep") plus any user-personalized BPE rules.
pub fn format_keywords_lines(sensitivity: f64, learned: &[LearnedBpe]) -> String {
    let (boost, threshold) = sensitivity_to_kws(sensitivity);
    // Single-syllable "Pep" gets a stricter threshold to avoid false wakes on words like "step"/"prep".
    let pep_boost = (boost - 0.25).max(0.80);
    let pep_threshold = (threshold + 0.08).min(0.45);

    let mut seen: Vec<String> = vec![
        "▁P E P PER".into(),
        "▁P E PP ER".into(),
        "▁HE Y ▁P E P".into(),
        "▁P E P".into(),
    ];
    let mut lines = vec![
        format!("▁P E P PER :{boost:.2} #{threshold:.2} @PEPPER"),
        format!("▁P E PP ER :{boost:.2} #{threshold:.2} @PEPPER"),
        format!("▁HE Y ▁P E P :{boost:.2} #{threshold:.2} @HEY_PEP"),
        format!("▁P E P :{pep_boost:.2} #{pep_threshold:.2} @PEP"),
    ];

    for entry in learned {
        let joined = entry.tokens.join(" ");
        if joined.is_empty() || seen.iter().any(|s| s == &joined) {
            continue;
        }
        seen.push(joined.clone());
        let (b, th, tag) = match entry.variant {
            WakeCall::Pep => (pep_boost, pep_threshold, "PEP"),
            WakeCall::HeyPep => (boost, threshold, "HEY_PEP"),
            WakeCall::Pepper => (boost, threshold, "PEPPER"),
        };
        lines.push(format!("{joined} :{b:.2} #{th:.2} @{tag}"));
    }

    lines.join("\n")
}

/// Backward-compatible wrapper used by tests/benchmarks without personalized rules.
pub fn format_keywords_line(sensitivity: f64) -> String {
    format_keywords_lines(sensitivity, &[])
}

/// Cleans a raw Whisper transcript:
/// - trims whitespace
/// - drops known silence hallucinations ("[BLANK_AUDIO]", "Thank you.", "you", etc.)
/// - strips a leading wake word ("pepper," / "hey pepper,")
pub fn clean_transcript(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return String::new();
    }

    // Remove bracketed non-speech tokens such as [BLANK_AUDIO] or (music).
    for marker in [
        "[BLANK_AUDIO]",
        "[blank_audio]",
        "[Music]",
        "[music]",
        "[Silence]",
        "[silence]",
        "(music)",
        "(silence)",
    ] {
        s = s.replace(marker, "");
    }
    s = s.trim().to_string();

    // Strip a leading "hey pepper" / "pepper" / "hey pep" / "pep" wake prefix (with word boundary).
    let lower = s.to_ascii_lowercase();
    for prefix in [
        "hey, pepper",
        "hey pepper",
        "pepper",
        "hey, pep",
        "hey pep",
        "pep",
    ] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let next = rest.chars().next();
            if next.is_none() || matches!(next, Some(' ' | ',' | '.' | ':' | ';' | '!' | '?')) {
                let cut = prefix.len();
                let tail = s[cut..].trim_start_matches(|c: char| {
                    c.is_whitespace() || matches!(c, ',' | '.' | ':' | ';' | '!' | '?')
                });
                s = tail.to_string();
                break;
            }
        }
    }

    let s = s.trim().to_string();
    if s.is_empty() {
        return String::new();
    }

    // Filter classic short Whisper silence hallucinations.
    let norm = s
        .to_ascii_lowercase()
        .trim_matches(|c: char| !c.is_alphanumeric() && c != ' ')
        .to_string();
    const HALLUCINATIONS: &[&str] = &[
        "",
        "you",
        "thank you",
        "thank you for watching",
        "thanks for watching",
        "thank you very much",
        "subscribe",
        "bye",
        "okay",
    ];
    if HALLUCINATIONS.contains(&norm.as_str()) {
        return String::new();
    }

    s
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Armed,
    Listening {
        since: Instant,
        last_speech: Instant,
        heard_speech: bool,
        last_partial: Option<Instant>,
    },
    Transcribing,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Feed `samples` to the KWS stream while VAD detects speech (plus tail hangover flush).
    FeedKws(Vec<f32>),
    /// Reset KWS stream after sustained silence so stale partial paths never linger.
    ResetKws,
    /// Wake word fired: reset KWS stream, warm/lazy-load Whisper, switch UI to listening.
    WakeDetected,
    /// Submit a partial decode job (only emitted when decoder is idle).
    DecodePartial(Vec<f32>),
    /// Submit the final decode job for the completed utterance.
    DecodeFinal(Vec<f32>),
    /// Listening timed out with no speech — return to Armed.
    ListenTimeout,
}

pub struct Cascade {
    phase: Phase,
    preroll: PreRoll,
    utterance: Vec<f32>,
    prev_speaking: bool,
    kws_tail_left: usize,
    kws_silent_frames: usize,
    kws_needs_reset: bool,
    pub live_partials: bool,
}

impl Default for Cascade {
    fn default() -> Self {
        Self::new(true)
    }
}

impl Cascade {
    pub fn new(live_partials: bool) -> Self {
        Self {
            phase: Phase::Armed,
            preroll: PreRoll::new(PREROLL_SAMPLES),
            utterance: Vec::with_capacity(TARGET_SAMPLE_RATE * 6),
            prev_speaking: false,
            kws_tail_left: 0,
            kws_silent_frames: 0,
            kws_needs_reset: false,
            live_partials,
        }
    }

    pub fn preroll_tail(&self, max_samples: usize) -> Vec<f32> {
        self.preroll.tail(max_samples)
    }

    pub fn phase_name(&self) -> &'static str {
        match self.phase {
            Phase::Armed => "armed",
            Phase::Listening { .. } => "listening",
            Phase::Transcribing => "transcribing",
        }
    }

    pub fn is_armed(&self) -> bool {
        matches!(self.phase, Phase::Armed)
    }

    /// Notify the cascade that the final transcription job finished.
    pub fn on_final_done(&mut self) {
        if matches!(self.phase, Phase::Transcribing) {
            self.utterance.clear();
            self.phase = Phase::Armed;
        }
    }

    /// Step the state machine for one 16 kHz mono frame.
    ///
    /// - `speaking`: current VAD speech flag.
    /// - `kws_hit`: whether KWS detected the wake word on the *previous* `FeedKws` call.
    /// - `decoder_busy`: whether the Whisper decode thread is currently running a job.
    pub fn step(
        &mut self,
        pcm: &[f32],
        speaking: bool,
        kws_hit: bool,
        decoder_busy: bool,
        now: Instant,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        let speech_onset = speaking && !self.prev_speaking;
        self.prev_speaking = speaking;

        match self.phase {
            Phase::Armed => {
                if kws_hit {
                    self.utterance.clear();
                    // Seed a short pre-roll so continuous speech after the wake word isn't clipped.
                    if speaking {
                        self.utterance
                            .extend_from_slice(&self.preroll.tail(WAKE_UTTERANCE_PREROLL));
                    }
                    self.kws_tail_left = 0;
                    self.kws_silent_frames = 0;
                    self.kws_needs_reset = false;
                    self.phase = Phase::Listening {
                        since: now,
                        last_speech: now,
                        heard_speech: false,
                        last_partial: None,
                    };
                    actions.push(Action::WakeDetected);
                    self.preroll.push(pcm);
                    return actions;
                }

                if speaking {
                    self.kws_tail_left = KWS_TAIL_FRAMES;
                    self.kws_silent_frames = 0;
                    self.kws_needs_reset = true;
                    let mut feed = if speech_onset {
                        self.preroll.tail(KWS_PREROLL_SAMPLES)
                    } else {
                        Vec::with_capacity(pcm.len())
                    };
                    feed.extend_from_slice(pcm);
                    actions.push(Action::FeedKws(feed));
                } else if self.kws_tail_left > 0 {
                    // Keep feeding trailing audio so Zipformer flushes its right-context lookahead
                    // right after standalone "Pepper" / "Hey Pep" / "Pep" calls.
                    self.kws_tail_left -= 1;
                    self.kws_silent_frames += 1;
                    actions.push(Action::FeedKws(pcm.to_vec()));
                } else if self.kws_needs_reset {
                    self.kws_silent_frames += 1;
                    if self.kws_silent_frames >= KWS_RESET_FRAMES {
                        self.kws_needs_reset = false;
                        self.kws_silent_frames = 0;
                        actions.push(Action::ResetKws);
                    }
                }
            }
            Phase::Listening {
                since,
                mut last_speech,
                mut heard_speech,
                mut last_partial,
            } => {
                self.utterance.extend_from_slice(pcm);
                if speaking {
                    last_speech = now;
                    heard_speech = true;
                }

                // Timeout when user says "Pepper" and then stays silent.
                if !heard_speech && now.saturating_duration_since(since) >= NO_SPEECH_TIMEOUT {
                    self.utterance.clear();
                    self.phase = Phase::Armed;
                    actions.push(Action::ListenTimeout);
                    self.preroll.push(pcm);
                    return actions;
                }

                // Utterance ended by trailing silence or 15 s cap.
                let silence_done =
                    heard_speech && now.saturating_duration_since(last_speech) >= SILENCE_END;
                let cap_hit = self.utterance.len() >= MAX_UTTERANCE_SAMPLES;
                if silence_done || cap_hit {
                    if self.utterance.len() >= MIN_SPEECH_SAMPLES && heard_speech {
                        let audio = std::mem::take(&mut self.utterance);
                        self.phase = Phase::Transcribing;
                        actions.push(Action::DecodeFinal(audio));
                    } else {
                        self.utterance.clear();
                        self.phase = Phase::Armed;
                        actions.push(Action::ListenTimeout);
                    }
                    self.preroll.push(pcm);
                    return actions;
                }

                // Throttled live partial decode (dropped if decoder is busy).
                if self.live_partials && heard_speech && !decoder_busy {
                    let due = last_partial
                        .map(|t| now.saturating_duration_since(t) >= PARTIAL_INTERVAL)
                        .unwrap_or_else(|| self.utterance.len() >= MIN_SPEECH_SAMPLES * 2);
                    if due && self.utterance.len() >= MIN_SPEECH_SAMPLES {
                        last_partial = Some(now);
                        actions.push(Action::DecodePartial(self.utterance.clone()));
                    }
                }

                self.phase = Phase::Listening {
                    since,
                    last_speech,
                    heard_speech,
                    last_partial,
                };
            }
            Phase::Transcribing => {
                // Ignore audio while final decode finishes; keep pre-roll warm.
            }
        }

        self.preroll.push(pcm);
        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_transcript_strips_wake_word_and_filters_hallucinations() {
        assert_eq!(clean_transcript("  Pepper, what time is it? "), "what time is it?");
        assert_eq!(clean_transcript("Hey Pepper open music"), "open music");
        assert_eq!(clean_transcript("Hey Pep, play jazz"), "play jazz");
        assert_eq!(clean_transcript("Pep open settings"), "open settings");
        assert_eq!(clean_transcript("People are here"), "People are here");
        assert_eq!(clean_transcript("Thank you."), "");
        assert_eq!(clean_transcript("[BLANK_AUDIO]"), "");
        assert_eq!(clean_transcript("you"), "");
        assert_eq!(clean_transcript("Play some lo-fi beats"), "Play some lo-fi beats");
    }

    #[test]
    fn kws_tail_flushes_after_speech_and_resets_after_silence() {
        let mut c = Cascade::new(true);
        let t0 = Instant::now();
        let frame = vec![0.05f32; 512];

        // Speech frame arms tail hangover.
        let a1 = c.step(&frame, true, false, false, t0);
        assert!(a1.iter().any(|a| matches!(a, Action::FeedKws(_))));

        // Next KWS_TAIL_FRAMES silent frames still feed KWS to flush right-context.
        let mut now = t0;
        for i in 0..KWS_TAIL_FRAMES {
            now += Duration::from_millis(32);
            let acts = c.step(&frame, false, false, false, now);
            assert!(
                acts.iter().any(|a| matches!(a, Action::FeedKws(_))),
                "tail frame {i} should still feed KWS"
            );
        }

        // After sustained silence, ResetKws fires once.
        let mut saw_reset = false;
        for _ in 0..KWS_RESET_FRAMES {
            now += Duration::from_millis(32);
            let acts = c.step(&frame, false, false, false, now);
            if acts.contains(&Action::ResetKws) {
                saw_reset = true;
                break;
            }
        }
        assert!(saw_reset, "expected Action::ResetKws after sustained silence");
    }

    #[test]
    fn format_keywords_includes_pepper_hey_pep_pep_and_learned_deduped() {
        let learned = vec![
            LearnedBpe {
                variant: WakeCall::Pepper,
                tokens: vec!["▁PA".into(), "PER".into()],
            },
            // Duplicate of base rule -> should not appear twice.
            LearnedBpe {
                variant: WakeCall::Pep,
                tokens: vec!["▁P".into(), "E".into(), "P".into()],
            },
        ];
        let text = format_keywords_lines(0.5, &learned);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 5);
        assert!(text.contains("▁P E P PER"));
        assert!(text.contains("▁P E PP ER"));
        assert!(text.contains("▁HE Y ▁P E P"));
        assert!(text.contains("▁P E P :"));
        assert!(text.contains("▁PA PER :"));
    }

    #[test]
    fn wake_word_silence_timeout_returns_to_armed() {
        let mut c = Cascade::new(true);
        let t0 = Instant::now();
        let frame = vec![0.0f32; 512];
        let a = c.step(&frame, false, true, false, t0);
        assert_eq!(a, vec![Action::WakeDetected]);
        assert_eq!(c.phase_name(), "listening");

        let a2 = c.step(&frame, false, false, false, t0 + Duration::from_secs(4));
        assert_eq!(a2, vec![Action::ListenTimeout]);
        assert_eq!(c.phase_name(), "armed");
    }

    #[test]
    fn speech_ends_after_700ms_silence_and_drops_busy_partials() {
        let mut c = Cascade::new(true);
        let t0 = Instant::now();
        let frame = vec![0.1f32; 512];

        assert_eq!(c.step(&frame, true, true, false, t0), vec![Action::WakeDetected]);

        // Feed 0.7 s of speech while decoder is busy -> no partial queued.
        let mut now = t0;
        for _ in 0..22 {
            now += Duration::from_millis(32);
            let acts = c.step(&frame, true, false, true, now);
            assert!(
                !acts.iter().any(|a| matches!(a, Action::DecodePartial(_))),
                "partial must be dropped when decoder is busy"
            );
        }

        // Now decoder becomes idle -> partial should fire.
        now += Duration::from_millis(32);
        let acts = c.step(&frame, true, false, false, now);
        assert!(acts.iter().any(|a| matches!(a, Action::DecodePartial(_))));

        // Silence for 700 ms -> final decode emitted.
        let final_acts = c.step(&frame, false, false, false, now + Duration::from_millis(750));
        assert!(final_acts.iter().any(|a| matches!(a, Action::DecodeFinal(_))));
        assert_eq!(c.phase_name(), "transcribing");

        c.on_final_done();
        assert_eq!(c.phase_name(), "armed");
    }

    #[test]
    fn caps_utterance_at_15_seconds() {
        let mut c = Cascade::new(false);
        let t0 = Instant::now();
        let frame = vec![0.1f32; 512];
        let _ = c.step(&frame, true, true, false, t0);

        let mut fired_final = false;
        let mut now = t0;
        for _ in 0..480 {
            now += Duration::from_millis(32);
            let acts = c.step(&frame, true, false, false, now);
            if acts.iter().any(|a| matches!(a, Action::DecodeFinal(_))) {
                fired_final = true;
                break;
            }
        }
        assert!(fired_final, "expected 15 s cap to emit DecodeFinal");
    }
}
