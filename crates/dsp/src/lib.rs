//! WAHBxMic real-time DSP chain.
//!
//! Signal order (chosen for voice, not copied from a list):
//! DC removal -> high-pass -> RNNoise AI suppression (48 kHz) -> noise gate
//! -> 5-band peaking EQ -> de-esser -> compressor -> AGC -> limiter.
//!
//! Everything is sample-by-sample with preallocated state; `process_block`
//! performs no heap allocation after construction.

use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const RNNOISE_RATE: u32 = 48_000;
pub const RNNOISE_FRAME: usize = 480; // 10 ms at 48 kHz
pub const EQ_FREQS: [f32; 5] = [100.0, 300.0, 1_000.0, 3_000.0, 8_000.0];

/// All user-controllable processing parameters. Mirrored in the frontend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Params {
    pub bypass: bool,
    /// 0 = Natural, 1 = Balanced, 2 = Strong, 3 = Maximum
    pub noise_level: u8,
    pub noise_enabled: bool,
    pub gate_enabled: bool,
    pub gate_threshold_db: f32,
    pub highpass_enabled: bool,
    pub highpass_hz: f32,
    pub eq_enabled: bool,
    /// Gains in dB for EQ_FREQS.
    pub eq_gains_db: [f32; 5],
    pub comp_enabled: bool,
    pub comp_threshold_db: f32,
    pub comp_ratio: f32,
    pub comp_attack_ms: f32,
    pub comp_release_ms: f32,
    pub comp_makeup_db: f32,
    pub deesser_enabled: bool,
    /// 0.0 ..= 1.0
    pub deesser_amount: f32,
    pub agc_enabled: bool,
    pub agc_target_db: f32,
    pub output_gain_db: f32,
}

impl Default for Params {
    /// First-run default = the transparent "Clean Laptop Mic" config.
    /// A laptop mic that already has good built-in noise reduction must
    /// not be buried under a second full processing chain: that stacking
    /// is what made v1.1.0 sound muffled/robotic on clean microphones.
    fn default() -> Self {
        Self::clean_laptop()
    }
}

impl Params {
    /// Transparent preset for an already-clean laptop microphone:
    /// gentle adaptive suppression, near-flat EQ, no gate, no AGC,
    /// feather-light compression and de-essing, 60 Hz high-pass only.
    pub fn clean_laptop() -> Self {
        Self {
            bypass: false,
            noise_level: 0,
            noise_enabled: true,
            gate_enabled: false,
            gate_threshold_db: -55.0,
            highpass_enabled: true,
            highpass_hz: 60.0,
            eq_enabled: true,
            eq_gains_db: [0.0, 0.0, 0.0, 1.0, 1.0],
            comp_enabled: true,
            comp_threshold_db: -14.0,
            comp_ratio: 2.0,
            comp_attack_ms: 10.0,
            comp_release_ms: 180.0,
            comp_makeup_db: 0.5,
            deesser_enabled: true,
            deesser_amount: 0.2,
            agc_enabled: false,
            agc_target_db: -16.0,
            output_gain_db: 0.0,
        }
    }

    /// Base dry/wet mix for RNNoise per level (before speech adaptation).
    /// v1.1.0 used 0.85/1.0/1.0 for Balanced/Strong/Maximum, so most
    /// presets replaced the voice with the denoiser output entirely.
    pub fn noise_wet(&self) -> f32 {
        match self.noise_level {
            0 => 0.40,
            1 => 0.65,
            2 => 0.85,
            _ => 1.0,
        }
    }

    /// Speech-adaptive wet mix: when RNNoise is confident this frame is
    /// speech, back the denoiser off so the natural voice (already clean
    /// on a good laptop mic) passes through; between words, apply the
    /// full base mix so room noise is still killed. Maximum stays
    /// aggressive on purpose.
    pub fn adaptive_wet(&self, speech_probability: f32) -> f32 {
        let depth = match self.noise_level {
            0 => 0.65,
            1 => 0.55,
            2 => 0.40,
            _ => 0.15,
        };
        let prob = speech_probability.clamp(0.0, 1.0);
        // Smoothstep so mid probabilities do not cause wet pumping.
        let shaped = prob * prob * (3.0 - 2.0 * prob);
        self.noise_wet() * (1.0 - depth * shaped)
    }

    pub fn effective_gate_db(&self) -> f32 {
        if self.noise_level >= 3 {
            self.gate_threshold_db + 6.0
        } else {
            self.gate_threshold_db
        }
    }
}

pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}
pub fn lin_to_db(lin: f32) -> f32 {
    20.0 * lin.max(1e-9).log10()
}

#[derive(Debug, Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            ..Default::default()
        }
    }
    fn set_highpass(&mut self, sr: f32, freq: f32, q: f32) {
        let w = std::f32::consts::TAU * freq.clamp(20.0, sr * 0.45) / sr;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        self.b0 = ((1.0 + cos) / 2.0) / a0;
        self.b1 = (-(1.0 + cos)) / a0;
        self.b2 = ((1.0 + cos) / 2.0) / a0;
        self.a1 = (-2.0 * cos) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }
    fn set_peaking(&mut self, sr: f32, freq: f32, q: f32, gain_db: f32) {
        let a = db_to_lin(gain_db / 2.0);
        let w = std::f32::consts::TAU * freq.clamp(20.0, sr * 0.45) / sr;
        let (sin, cos) = w.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha / a;
        self.b0 = (1.0 + alpha * a) / a0;
        self.b1 = (-2.0 * cos) / a0;
        self.b2 = (1.0 - alpha * a) / a0;
        self.a1 = (-2.0 * cos) / a0;
        self.a2 = (1.0 - alpha / a) / a0;
    }
    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

/// Live level snapshot shared with the UI.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Levels {
    pub input_rms_db: f32,
    pub input_peak_db: f32,
    pub output_rms_db: f32,
    pub output_peak_db: f32,
    pub noise_floor_db: f32,
    pub clipping: bool,
    pub rnnoise_active: bool,
    pub voice_active: bool,
}

pub struct Processor {
    sample_rate: u32,
    params: Params,
    // DC blocker state
    dc_x1: f32,
    dc_y1: f32,
    highpass: Biquad,
    eq: [Biquad; 5],
    cached: Params,
    // RNNoise
    denoise: Box<nnnoiseless::DenoiseState<'static>>,
    frame_in: [f32; RNNOISE_FRAME],
    frame_fill: usize,
    denoised_queue: VecDeque<f32>,
    wet_smooth: f32,
    // Gate / compressor / de-esser / AGC envelopes
    gate_env: f32,
    gate_gain: f32,
    comp_env: f32,
    deess_env: f32,
    deess_prev: f32,
    deess_gain: f32,
    agc_gain: f32,
    agc_env: f32,
    comp_gain: f32,
    gain_smooth: f32,
    bypass_mix: f32,
    started: bool,
    // Levels
    in_rms: f32,
    out_rms: f32,
    in_peak: f32,
    out_peak: f32,
    noise_floor: f32,
    clip_hold: u32,
    pub speech_probability: f32,
}

impl Processor {
    pub fn new(sample_rate: u32) -> Self {
        let params = Params::default();
        let initial_wet = params.noise_wet();
        let mut p = Self {
            sample_rate,
            cached: params.clone(),
            params,
            dc_x1: 0.0,
            dc_y1: 0.0,
            highpass: Biquad::identity(),
            eq: [Biquad::identity(); 5],
            denoise: nnnoiseless::DenoiseState::new(),
            frame_in: [0.0; RNNOISE_FRAME],
            frame_fill: 0,
            denoised_queue: VecDeque::with_capacity(RNNOISE_FRAME * 2),
            wet_smooth: initial_wet,
            gate_env: 0.0,
            gate_gain: 1.0,
            comp_env: 0.0,
            deess_env: 0.0,
            deess_prev: 0.0,
            deess_gain: 1.0,
            agc_gain: 1.0,
            agc_env: 0.0,
            comp_gain: 1.0,
            gain_smooth: 1.0,
            bypass_mix: 0.0,
            started: false,
            in_rms: 0.0,
            out_rms: 0.0,
            in_peak: 0.0,
            out_peak: 0.0,
            noise_floor: 0.001,
            clip_hold: 0,
            speech_probability: 0.0,
        };
        p.refresh_filters();
        p
    }

    pub fn set_params(&mut self, params: Params) {
        // Before the first sample, snap smoothing state so there is no
        // ramp from an arbitrary initial value; afterwards every change
        // (preset, Auto Optimize, bypass) crossfades instead of clicking.
        if !self.started {
            self.gain_smooth = db_to_lin(params.output_gain_db);
            self.bypass_mix = if params.bypass { 1.0 } else { 0.0 };
        }
        self.params = params;
    }
    pub fn params(&self) -> &Params {
        &self.params
    }
    pub fn rnnoise_active(&self) -> bool {
        self.params.noise_enabled && !self.params.bypass && self.sample_rate == RNNOISE_RATE
    }

    fn refresh_filters(&mut self) {
        let sr = self.sample_rate as f32;
        self.highpass
            .set_highpass(sr, self.params.highpass_hz, 0.707);
        for (i, band) in self.eq.iter_mut().enumerate() {
            band.set_peaking(sr, EQ_FREQS[i], 0.9, self.params.eq_gains_db[i]);
        }
        self.cached = self.params.clone();
    }

    fn coeff(&self, ms: f32) -> f32 {
        (-1.0 / (ms.max(0.1) * 0.001 * self.sample_rate as f32)).exp()
    }

    /// Feed one sample through RNNoise framing; returns the denoised sample
    /// (10 ms behind) or 0.0 while the first frame fills.
    fn denoise_sample(&mut self, x: f32) -> f32 {
        self.frame_in[self.frame_fill] = x;
        self.frame_fill += 1;
        if self.frame_fill == RNNOISE_FRAME {
            self.frame_fill = 0;
            // nnnoiseless expects i16-scale floats.
            let mut scaled = [0.0f32; RNNOISE_FRAME];
            for (i, s) in self.frame_in.iter().enumerate() {
                scaled[i] = s.clamp(-1.0, 1.0) * 32767.0;
            }
            let mut out = [0.0f32; RNNOISE_FRAME];
            self.speech_probability = self.denoise.process_frame(&mut out, &scaled);
            // Adapt wet to speech confidence, smoothed across frames:
            // release fast when speech starts (protect the voice),
            // re-engage slowly in pauses (no noise pumping), and ramp
            // per-sample inside the frame so there is no zipper noise.
            let target_wet = self.params.adaptive_wet(self.speech_probability);
            let alpha = if target_wet < self.wet_smooth {
                0.55
            } else {
                0.18
            };
            let wet_from = self.wet_smooth;
            self.wet_smooth += alpha * (target_wet - self.wet_smooth);
            let wet_to = self.wet_smooth;
            for i in 0..RNNOISE_FRAME {
                let t = (i + 1) as f32 / RNNOISE_FRAME as f32;
                let wet = wet_from + (wet_to - wet_from) * t;
                let denoised = out[i] / 32767.0;
                let mixed = self.frame_in[i] * (1.0 - wet) + denoised * wet;
                if self.denoised_queue.len() < RNNOISE_FRAME * 4 {
                    self.denoised_queue.push_back(mixed);
                }
            }
        }
        self.denoised_queue.pop_front().unwrap_or(0.0)
    }

    pub fn process_block(&mut self, samples: &mut [f32]) {
        if self.params.highpass_hz != self.cached.highpass_hz
            || self.params.eq_gains_db != self.cached.eq_gains_db
        {
            self.refresh_filters();
        }
        for s in samples.iter_mut() {
            *s = self.process_sample(*s);
        }
    }

    pub fn process_sample(&mut self, input: f32) -> f32 {
        self.started = true;
        let p = self.params.clone();
        // Level tracking (input, pre-processing)
        self.in_rms = self.in_rms * 0.999 + input * input * 0.001;
        self.in_peak = (self.in_peak * 0.9995).max(input.abs());
        if input.abs() >= 0.999 {
            self.clip_hold = self.sample_rate / 2;
        } else if self.clip_hold > 0 {
            self.clip_hold -= 1;
        }
        // Noise floor: slow minimum tracking of short-term RMS.
        let rms = self.in_rms.sqrt();
        if rms < self.noise_floor {
            self.noise_floor = self.noise_floor * 0.98 + rms * 0.02;
        } else {
            self.noise_floor = self.noise_floor * 0.99995 + rms * 0.00005;
        }

        // Bypass crossfade target; the actual mix happens at the end so
        // toggling bypass (A/B test) never clicks or jumps in level.
        let bypass_target = if p.bypass { 1.0 } else { 0.0 };
        let bc = self.coeff(25.0);
        self.bypass_mix = bc * self.bypass_mix + (1.0 - bc) * bypass_target;

        // DC removal
        let mut x = input - self.dc_x1 + 0.995 * self.dc_y1;
        self.dc_x1 = input;
        self.dc_y1 = x;

        if p.highpass_enabled {
            x = self.highpass.process(x);
        }

        if self.rnnoise_active() {
            x = self.denoise_sample(x);
        }

        // Noise gate (smooth, never hard-chops syllables)
        if p.gate_enabled {
            let a = self.coeff(2.0);
            let r = self.coeff(120.0);
            let level = x.abs();
            self.gate_env = if level > self.gate_env {
                a * self.gate_env + (1.0 - a) * level
            } else {
                r * self.gate_env + (1.0 - r) * level
            };
            let target = if lin_to_db(self.gate_env) > p.effective_gate_db() {
                1.0
            } else {
                0.15 // gentle floor instead of digital silence
            };
            let g = self.coeff(if target > self.gate_gain { 3.0 } else { 60.0 });
            self.gate_gain = g * self.gate_gain + (1.0 - g) * target;
            x *= self.gate_gain;
        }

        if p.eq_enabled {
            for band in self.eq.iter_mut() {
                x = band.process(x);
            }
        }

        // De-esser: detect sibilant energy with a one-pole high-pass
        // detector and duck overall gain briefly.
        if p.deesser_enabled && p.deesser_amount > 0.0 {
            let hf = (x - self.deess_prev).abs();
            self.deess_prev = x;
            let a = self.coeff(1.0);
            let r = self.coeff(40.0);
            self.deess_env = if hf > self.deess_env {
                a * self.deess_env + (1.0 - a) * hf
            } else {
                r * self.deess_env + (1.0 - r) * hf
            };
            let excess_db = (lin_to_db(self.deess_env) + 24.0).max(0.0);
            let reduction_db = (excess_db * p.deesser_amount).min(6.0);
            let target = db_to_lin(-reduction_db);
            let g = self.coeff(if target < self.deess_gain { 1.5 } else { 50.0 });
            self.deess_gain = g * self.deess_gain + (1.0 - g) * target;
            x *= self.deess_gain;
        }

        // Compressor (feed-forward, soft-ish knee via envelope smoothing)
        if p.comp_enabled {
            let a = self.coeff(p.comp_attack_ms);
            let r = self.coeff(p.comp_release_ms);
            let level = x.abs();
            self.comp_env = if level > self.comp_env {
                a * self.comp_env + (1.0 - a) * level
            } else {
                r * self.comp_env + (1.0 - r) * level
            };
            let env_db = lin_to_db(self.comp_env);
            let over = env_db - p.comp_threshold_db;
            let gain_db = if over > 0.0 {
                -over * (1.0 - 1.0 / p.comp_ratio.max(1.0)) + p.comp_makeup_db
            } else {
                p.comp_makeup_db * 0.35
            };
            // Smooth compressor gain so preset/Auto-Optimize changes and
            // makeup jumps ramp over ~30 ms instead of stepping.
            let gc = self.coeff(30.0);
            self.comp_gain = gc * self.comp_gain + (1.0 - gc) * db_to_lin(gain_db);
            x *= self.comp_gain;
        }

        // AGC: deliberately slow (anti-pumping). Long envelope, ~1 s gain
        // ramp, +/-12 dB clamp, 1.5 dB deadband, and it only adapts while
        // speech is present so room noise is never pumped up in pauses.
        if p.agc_enabled {
            let c = self.coeff(500.0);
            self.agc_env = c * self.agc_env + (1.0 - c) * x * x;
            let rms_db = lin_to_db(self.agc_env.sqrt());
            if rms_db > -50.0 {
                let want_db = (p.agc_target_db - rms_db).clamp(-12.0, 12.0);
                if (want_db - lin_to_db(self.agc_gain)).abs() > 1.5 {
                    let want = db_to_lin(want_db);
                    let g = self.coeff(1000.0);
                    self.agc_gain = g * self.agc_gain + (1.0 - g) * want;
                }
            }
            x *= self.agc_gain;
        }

        // Smoothed output gain: slider/preset/Auto-Optimize changes ramp.
        let oc = self.coeff(40.0);
        self.gain_smooth = oc * self.gain_smooth + (1.0 - oc) * db_to_lin(p.output_gain_db);
        x *= self.gain_smooth;

        // Limiter: soft knee into a hard ceiling at -0.3 dBFS.
        let ceiling = 0.966;
        if x.abs() > ceiling {
            x = ceiling * (x / ceiling).tanh();
        }
        let processed = x.clamp(-0.99, 0.99);
        let out = processed * (1.0 - self.bypass_mix) + input.clamp(-0.99, 0.99) * self.bypass_mix;
        self.track_output(out);
        out
    }

    fn track_output(&mut self, out: f32) {
        self.out_rms = self.out_rms * 0.999 + out * out * 0.001;
        self.out_peak = (self.out_peak * 0.9995).max(out.abs());
    }

    pub fn levels(&self) -> Levels {
        Levels {
            input_rms_db: lin_to_db(self.in_rms.sqrt()),
            input_peak_db: lin_to_db(self.in_peak),
            output_rms_db: lin_to_db(self.out_rms.sqrt()),
            output_peak_db: lin_to_db(self.out_peak),
            noise_floor_db: lin_to_db(self.noise_floor),
            clipping: self.clip_hold > 0,
            rnnoise_active: self.rnnoise_active(),
            voice_active: lin_to_db(self.in_rms.sqrt()) > lin_to_db(self.noise_floor) + 8.0,
        }
    }
}

/// Auto Optimize recommendation from measured room/mic statistics.
/// Pure function so it is unit-testable and honest about its inputs.
pub fn recommend(noise_floor_db: f32, peak_db: f32, speech_rms_db: f32) -> Params {
    // Already-clean mic (low measured noise floor, e.g. a laptop with
    // good built-in noise reduction): recommend the transparent config
    // instead of stacking Strong suppression on a clean signal.
    if noise_floor_db <= -50.0 {
        let mut p = Params::clean_laptop();
        if peak_db > -3.0 {
            p.comp_makeup_db = 0.0;
            p.comp_threshold_db = -12.0;
            p.comp_ratio = 3.0;
        } else if speech_rms_db < -34.0 {
            // Very quiet clean mic: a little more gentle lift, still no AGC.
            p.comp_threshold_db = -20.0;
            p.comp_makeup_db = 2.0;
        }
        return p;
    }
    let mut p = Params::clean_laptop();
    p.noise_level = if noise_floor_db > -35.0 {
        3
    } else if noise_floor_db > -42.0 {
        2
    } else {
        1
    };
    p.gate_enabled = noise_floor_db > -42.0;
    p.gate_threshold_db = (noise_floor_db + 7.0).clamp(-60.0, -32.0);
    p.highpass_hz = if noise_floor_db > -40.0 { 90.0 } else { 70.0 };
    p.eq_gains_db = [0.0, -0.5, 0.5, 2.0, 2.0];
    p.deesser_amount = 0.3;
    p.comp_enabled = true;
    p.comp_threshold_db = -18.0;
    p.comp_ratio = 2.5;
    p.comp_makeup_db = 2.0;
    p.agc_enabled = speech_rms_db < -28.0;
    if speech_rms_db < -30.0 {
        p.comp_makeup_db = 4.0;
        p.comp_threshold_db = -22.0;
    } else if peak_db > -3.0 {
        p.comp_makeup_db = 0.0;
        p.comp_threshold_db = -14.0;
        p.comp_ratio = 3.5;
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, sr: u32, secs: f32, amp: f32) -> Vec<f32> {
        (0..(sr as f32 * secs) as usize)
            .map(|i| amp * (std::f32::consts::TAU * freq * i as f32 / sr as f32).sin())
            .collect()
    }
    fn rms(v: &[f32]) -> f32 {
        (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
    }
    fn quiet_params() -> Params {
        Params {
            noise_enabled: false,
            gate_enabled: false,
            eq_enabled: false,
            comp_enabled: false,
            deesser_enabled: false,
            agc_enabled: false,
            highpass_enabled: false,
            ..Params::default()
        }
    }

    #[test]
    fn bypass_is_transparent() {
        let mut proc = Processor::new(48_000);
        proc.set_params(Params {
            bypass: true,
            ..Params::default()
        });
        let mut buf = sine(440.0, 48_000, 0.1, 0.5);
        let orig = buf.clone();
        proc.process_block(&mut buf);
        assert_eq!(buf, orig);
    }

    #[test]
    fn highpass_attenuates_rumble() {
        let mut proc = Processor::new(48_000);
        proc.set_params(Params {
            highpass_enabled: true,
            highpass_hz: 120.0,
            ..quiet_params()
        });
        let mut buf = sine(40.0, 48_000, 1.0, 0.5);
        proc.process_block(&mut buf);
        assert!(rms(&buf[24_000..]) < 0.12, "rms={}", rms(&buf[24_000..]));
    }

    #[test]
    fn eq_boost_raises_band_energy() {
        let run = |gain: f32| {
            let mut proc = Processor::new(48_000);
            let mut p = quiet_params();
            p.eq_enabled = true;
            p.eq_gains_db = [0.0, 0.0, 0.0, gain, 0.0];
            proc.set_params(p);
            let mut buf = sine(3_000.0, 48_000, 0.5, 0.2);
            proc.process_block(&mut buf);
            rms(&buf[12_000..])
        };
        assert!(run(10.0) > run(0.0) * 1.8);
    }

    #[test]
    fn compressor_and_limiter_tame_loud_signal() {
        let mut proc = Processor::new(48_000);
        let mut p = quiet_params();
        p.comp_enabled = true;
        p.comp_threshold_db = -18.0;
        p.comp_ratio = 4.0;
        p.comp_makeup_db = 0.0;
        proc.set_params(p);
        let mut buf = sine(440.0, 48_000, 1.0, 0.95);
        proc.process_block(&mut buf);
        let peak = buf[24_000..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak < 0.75 && peak > 0.1, "peak={peak}");
    }

    #[test]
    fn limiter_never_exceeds_ceiling() {
        let mut proc = Processor::new(48_000);
        let mut p = quiet_params();
        p.output_gain_db = 24.0;
        proc.set_params(p);
        let mut buf = sine(440.0, 48_000, 0.2, 0.9);
        proc.process_block(&mut buf);
        assert!(buf.iter().all(|x| x.abs() <= 0.99));
    }

    #[test]
    fn rnnoise_reduces_white_noise() {
        let mut proc = Processor::new(48_000);
        let mut p = quiet_params();
        p.noise_enabled = true;
        p.noise_level = 2;
        proc.set_params(p);
        // Deterministic pseudo-noise (LCG), no external rand crate.
        let mut seed: u32 = 0x1234_5678;
        let mut buf: Vec<f32> = (0..48_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 9) as f32 / (1 << 23) as f32 - 1.0) * 0.25
            })
            .collect();
        let before = rms(&buf[24_000..]);
        proc.process_block(&mut buf);
        let after = rms(&buf[24_000..]);
        assert!(after < before * 0.6, "before={before} after={after}");
        assert!(proc.levels().rnnoise_active);
    }

    #[test]
    fn rnnoise_inactive_off_48k() {
        let mut proc = Processor::new(44_100);
        proc.set_params(Params::default());
        assert!(!proc.levels().rnnoise_active);
    }

    #[test]
    fn gate_suppresses_below_threshold() {
        let mut proc = Processor::new(48_000);
        let mut p = quiet_params();
        p.gate_enabled = true;
        p.gate_threshold_db = -40.0;
        proc.set_params(p);
        let mut buf = sine(440.0, 48_000, 1.0, 0.001); // -60 dBFS
        proc.process_block(&mut buf);
        assert!(rms(&buf[36_000..]) < 0.0004);
    }

    #[test]
    fn recommend_scales_with_noise() {
        assert_eq!(recommend(-70.0, -10.0, -20.0).noise_level, 0);
        assert_eq!(recommend(-30.0, -10.0, -20.0).noise_level, 3);
        assert_eq!(recommend(-46.0, -10.0, -20.0).noise_level, 1);
        assert_eq!(recommend(-38.0, -10.0, -20.0).noise_level, 2);
        // Clean mic: transparent config, no gate/AGC stacking.
        let clean = recommend(-58.0, -10.0, -20.0);
        assert!(!clean.gate_enabled && !clean.agc_enabled);
        assert!(clean.eq_gains_db.iter().all(|g| g.abs() <= 1.0));
        assert_eq!(clean.highpass_hz, 60.0);
        let hot = recommend(-55.0, -1.0, -12.0);
        assert_eq!(hot.comp_makeup_db, 0.0);
    }

    #[test]
    fn adaptive_wet_protects_speech() {
        for (level, max_speech_wet) in [(0u8, 0.18f32), (1, 0.35), (2, 0.55), (3, 0.90)] {
            let p = Params {
                noise_level: level,
                ..Params::default()
            };
            let silence = p.adaptive_wet(0.0);
            let speech = p.adaptive_wet(1.0);
            println!("level {level}: wet silence={silence:.3} speech={speech:.3}");
            assert_eq!(silence, p.noise_wet());
            assert!(speech < silence, "level {level}");
            assert!(
                speech <= max_speech_wet,
                "level {level} speech wet {speech}"
            );
        }
        // Base mixes are no longer full-wet below Maximum.
        assert!(
            Params {
                noise_level: 0,
                ..Params::default()
            }
            .noise_wet()
                <= 0.45
        );
        assert!(
            Params {
                noise_level: 1,
                ..Params::default()
            }
            .noise_wet()
                <= 0.70
        );
        assert!(
            Params {
                noise_level: 2,
                ..Params::default()
            }
            .noise_wet()
                <= 0.90
        );
    }

    fn harmonic_voice(sr: u32, secs: f32) -> Vec<f32> {
        // Speech-like: 120 Hz fundamental + decaying harmonics with a
        // slow amplitude envelope, peak ~0.35.
        (0..(sr as f32 * secs) as usize)
            .map(|i| {
                let t = i as f32 / sr as f32;
                let env = 0.75 + 0.25 * (std::f32::consts::TAU * 3.0 * t).sin();
                let mut v = 0.0;
                for (h, amp) in [
                    (1.0, 1.0),
                    (2.0, 0.55),
                    (3.0, 0.35),
                    (4.0, 0.22),
                    (6.0, 0.14),
                    (8.0, 0.09),
                    (12.0, 0.05),
                    (20.0, 0.03),
                ] {
                    v += amp * (std::f32::consts::TAU * 120.0 * h * t).sin();
                }
                v * 0.16 * env
            })
            .collect()
    }

    #[test]
    fn clean_preset_preserves_clean_voice() {
        let input = harmonic_voice(48_000, 2.0);
        let mut proc = Processor::new(48_000);
        proc.set_params(Params::clean_laptop());
        let mut buf = input.clone();
        proc.process_block(&mut buf);
        // Compare steady-state second half. RNNoise adds ~10 ms latency
        // and the filters shift phase, so search the best alignment lag
        // and also compare harmonic amplitudes directly (spectrum is
        // what "muffled" destroys: lost highs / boosted lows).
        let a = &input[48_000..72_000];
        let ratio = rms(&buf[48_000..72_000]) / rms(a);
        let mut corr = 0.0f32;
        for lag in 380..=580usize {
            let b = &buf[48_000 + lag..72_000 + lag];
            let dot: f32 = a.iter().zip(b).map(|(x, y)| x * y).sum();
            let c = dot
                / (a.iter().map(|x| x * x).sum::<f32>().sqrt()
                    * b.iter().map(|y| y * y).sum::<f32>().sqrt());
            corr = corr.max(c);
        }
        let goertzel = |v: &[f32], freq: f32| {
            let w = std::f32::consts::TAU * freq / 48_000.0;
            let (mut re, mut im) = (0.0f32, 0.0f32);
            for (i, x) in v.iter().enumerate() {
                re += x * (w * i as f32).cos();
                im -= x * (w * i as f32).sin();
            }
            (re * re + im * im).sqrt() / v.len() as f32
        };
        let seg_in = &input[48_000..72_000];
        let seg_out = &buf[48_000..72_000];
        let mut harm = String::new();
        for f in [120.0, 360.0, 960.0, 2_400.0] {
            let r = goertzel(seg_out, f) / goertzel(seg_in, f).max(1e-9);
            harm.push_str(&format!(" {f:.0}Hz={r:.2}"));
            assert!((0.55..=1.45).contains(&r), "harmonic {f}Hz ratio {r}");
        }
        println!("clean preset: rms ratio={ratio:.3} best-lag correlation={corr:.3} speech_prob={:.3} harmonics:{harm}",
                 proc.speech_probability);
        assert!((0.75..=1.30).contains(&ratio), "rms ratio {ratio}");
        assert!(corr > 0.80, "correlation {corr} (voice mangled)");
    }

    #[test]
    fn strong_still_kills_noise_only() {
        let mut proc = Processor::new(48_000);
        let mut p = quiet_params();
        p.noise_enabled = true;
        p.noise_level = 2; // Strong
        proc.set_params(p);
        let mut seed: u32 = 0x8765_4321;
        let mut buf: Vec<f32> = (0..96_000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((seed >> 9) as f32 / (1 << 23) as f32 - 1.0) * 0.25
            })
            .collect();
        let before = rms(&buf[48_000..]);
        proc.process_block(&mut buf);
        let after = rms(&buf[48_000..]);
        println!(
            "strong noise-only: before={before:.4} after={after:.4} ({:.1} dB)",
            lin_to_db(after / before)
        );
        assert!(after < before * 0.5, "before={before} after={after}");
    }

    #[test]
    fn output_gain_change_ramps_not_steps() {
        let mut proc = Processor::new(48_000);
        proc.set_params(quiet_params());
        let mut buf = sine(440.0, 48_000, 1.0, 0.2);
        proc.process_block(&mut buf[..24_000]);
        // Jump output gain by +12 dB mid-stream: the next samples must
        // ramp up gradually, not step instantly to 4x.
        let mut p = quiet_params();
        p.output_gain_db = 12.0;
        proc.set_params(p);
        let mut tail = sine(440.0, 48_000, 0.5, 0.2);
        proc.process_block(&mut tail);
        assert!(
            rms(&tail[..480]) < 0.25,
            "stepped too fast: {}",
            rms(&tail[..480])
        );
        assert!(
            rms(&tail[19_200..]) > 0.45,
            "never reached target: {}",
            rms(&tail[19_200..])
        );
    }

    #[test]
    fn bypass_toggle_crossfades() {
        let mut proc = Processor::new(48_000);
        let mut p = quiet_params();
        p.output_gain_db = -20.0; // processed is much quieter than raw
        proc.set_params(p.clone());
        let mut buf = sine(440.0, 48_000, 1.0, 0.5);
        proc.process_block(&mut buf[..24_000]);
        p.bypass = true;
        proc.set_params(p);
        let mut tail = sine(440.0, 48_000, 0.5, 0.5);
        proc.process_block(&mut tail);
        // Immediately after toggling it is still near processed level,
        // and only later reaches the raw level: a crossfade, no click.
        assert!(
            rms(&tail[..480]) < 0.18,
            "jumped instantly: {}",
            rms(&tail[..480])
        );
        assert!((rms(&tail[19_200..]) - 0.354).abs() < 0.03);
    }

    #[test]
    fn agc_does_not_pump_silence() {
        let mut proc = Processor::new(48_000);
        let mut p = quiet_params();
        p.agc_enabled = true;
        proc.set_params(p);
        // Near-silence room noise for 2 s must stay near-silence.
        let mut buf = sine(300.0, 48_000, 2.0, 0.0005);
        proc.process_block(&mut buf);
        assert!(
            rms(&buf[72_000..]) < 0.002,
            "pumped: {}",
            rms(&buf[72_000..])
        );
    }

    #[test]
    fn params_serde_roundtrip() {
        let p = Params::default();
        let json = serde_json::to_string(&p).unwrap();
        let back: Params = serde_json::from_str(&json).unwrap();
        assert_eq!(p, back);
        assert!(json.contains("noiseLevel"));
    }
}
