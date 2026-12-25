// Audio capture (cpal / WASAPI) with mono downmix, 16 kHz resampling, and
// lock-free bounded channel handoff so the audio thread never blocks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use crossbeam_channel::{Sender, TrySendError};

pub const TARGET_SAMPLE_RATE: usize = 16_000;
/// 32 ms at 16 kHz — matches Silero VAD's native 512-sample window.
pub const FRAME_SAMPLES: usize = 512;

/// Stateful linear resampler + mono downmixer for arbitrary input rates -> 16 kHz mono.
#[derive(Debug, Clone)]
pub struct DownmixResampler {
    in_rate: f64,
    out_rate: f64,
    step: f64,
    pos: f64,
    prev: f32,
    has_prev: bool,
}

impl DownmixResampler {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        let in_r = in_rate.max(1) as f64;
        let out_r = out_rate.max(1) as f64;
        Self {
            in_rate: in_r,
            out_rate: out_r,
            step: in_r / out_r,
            pos: 0.0,
            prev: 0.0,
            has_prev: false,
        }
    }

    /// Convert interleaved multi-channel `f32` samples to 16 kHz mono.
    pub fn process_interleaved(&mut self, data: &[f32], channels: usize, out: &mut Vec<f32>) {
        if channels == 0 || data.is_empty() {
            return;
        }
        let frames = data.len() / channels;
        if frames == 0 {
            return;
        }
        // Fast path: already mono at target rate.
        if channels == 1 && (self.in_rate - self.out_rate).abs() < 1.0 {
            out.extend_from_slice(&data[..frames]);
            return;
        }

        // Downmix to mono once for this buffer.
        let mut mono = Vec::with_capacity(frames);
        if channels == 1 {
            mono.extend_from_slice(&data[..frames]);
        } else {
            let inv = 1.0 / channels as f32;
            for f in 0..frames {
                let mut sum = 0.0f32;
                let base = f * channels;
                for c in 0..channels {
                    sum += data[base + c];
                }
                mono.push(sum * inv);
            }
        }

        if (self.in_rate - self.out_rate).abs() < 1.0 {
            out.extend_from_slice(&mono);
            return;
        }

        let len = mono.len() as f64;
        if !self.has_prev {
            self.prev = mono[0];
            self.has_prev = true;
        }

        while self.pos < len {
            let idx = self.pos.floor() as isize;
            let frac = (self.pos - self.pos.floor()) as f32;
            let s0 = if idx < 0 { self.prev } else { mono[idx as usize] };
            let next_idx = idx + 1;
            let s1 = if next_idx as usize >= mono.len() {
                mono[mono.len() - 1]
            } else {
                mono[next_idx as usize]
            };
            out.push(s0 + (s1 - s0) * frac);
            self.pos += self.step;
        }

        self.pos -= len;
        self.prev = mono[mono.len() - 1];
    }
}

/// Computes root-mean-square amplitude in [0, 1].
pub fn rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f32 = samples.iter().map(|s| s * s).sum();
    (sum / samples.len() as f32).sqrt().min(1.0)
}

/// Open the default input device and stream 16 kHz mono frames into `tx`.
/// Returns an active `cpal::Stream` (must be kept alive) or an error description.
pub fn open_default_mic(
    tx: Sender<Vec<f32>>,
    error_flag: Arc<AtomicBool>,
) -> Result<(Stream, u32, u16), String> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "No default microphone device found.".to_string())?;
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Could not query microphone config: {e}"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let in_rate = config.sample_rate.0;
    let channels = config.channels;
    let ch = channels as usize;

    let mut resampler = DownmixResampler::new(in_rate, TARGET_SAMPLE_RATE as u32);
    let mut resampled: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 2);
    let mut pending: Vec<f32> = Vec::with_capacity(FRAME_SAMPLES * 2);

    let err_flag = error_flag.clone();
    let err_fn = move |err: cpal::StreamError| {
        crate::log::line(format!("voice mic error: {err}"));
        err_flag.store(true, Ordering::Relaxed);
    };

    let mut emit_chunk = move |samples: &[f32]| {
        resampled.clear();
        resampler.process_interleaved(samples, ch, &mut resampled);
        pending.extend_from_slice(&resampled);
        while pending.len() >= FRAME_SAMPLES {
            let frame: Vec<f32> = pending.drain(..FRAME_SAMPLES).collect();
            match tx.try_send(frame) {
                Ok(()) | Err(TrySendError::Full(_)) => {}
                Err(TrySendError::Disconnected(_)) => break,
            }
        }
    };

    let stream = match sample_format {
        SampleFormat::F32 => device.build_input_stream(
            &config,
            move |data: &[f32], _| emit_chunk(data),
            err_fn,
            None,
        ),
        SampleFormat::I16 => {
            let mut conv = Vec::new();
            device.build_input_stream(
                &config,
                move |data: &[i16], _| {
                    conv.clear();
                    conv.reserve(data.len());
                    for &s in data {
                        conv.push(s as f32 / i16::MAX as f32);
                    }
                    emit_chunk(&conv);
                },
                err_fn,
                None,
            )
        }
        SampleFormat::U16 => {
            let mut conv = Vec::new();
            device.build_input_stream(
                &config,
                move |data: &[u16], _| {
                    conv.clear();
                    conv.reserve(data.len());
                    for &s in data {
                        conv.push((s as f32 - 32768.0) / 32768.0);
                    }
                    emit_chunk(&conv);
                },
                err_fn,
                None,
            )
        }
        other => return Err(format!("Unsupported microphone sample format: {other:?}")),
    }
    .map_err(|e| format!("Could not open microphone stream: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("Could not start microphone stream: {e}"))?;

    Ok((stream, in_rate, channels))
}

pub const MIC_RETRY_BACKOFF: Duration = Duration::from_secs(2);

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    #[test]
    fn resampler_48k_stereo_to_16k_mono_length_and_freq() {
        let in_rate = 48_000;
        let duration_s = 1.0f32;
        let freq = 440.0f32;
        let frames = (in_rate as f32 * duration_s) as usize;
        let mut stereo = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (TAU * freq * (i as f32) / in_rate as f32).sin();
            stereo.push(s);
            stereo.push(s);
        }

        let mut rs = DownmixResampler::new(in_rate, 16_000);
        let mut out = Vec::new();
        // Feed in irregular chunks to verify state continuity.
        for chunk in stereo.chunks(960) {
            rs.process_interleaved(chunk, 2, &mut out);
        }

        // Expect ~16,000 samples (allow tiny boundary delta).
        assert!(
            (out.len() as isize - 16_000).abs() <= 2,
            "expected ~16000 samples, got {}",
            out.len()
        );

        // Estimate frequency by zero-crossings (rising edge count over 1 s).
        let crossings = out
            .windows(2)
            .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
            .count();
        assert!(
            (crossings as isize - 440).abs() <= 2,
            "expected ~440 Hz, measured {crossings} Hz"
        );
    }

    #[test]
    fn resampler_passthrough_16k_mono() {
        let input = vec![0.1, 0.2, 0.3, 0.4];
        let mut rs = DownmixResampler::new(16_000, 16_000);
        let mut out = Vec::new();
        rs.process_interleaved(&input, 1, &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn rms_computes_expected_level() {
        assert_eq!(rms(&[]), 0.0);
        assert!((rms(&[0.5, -0.5, 0.5, -0.5]) - 0.5).abs() < 1e-5);
    }
}
