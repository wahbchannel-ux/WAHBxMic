//! Real-time audio engine: cpal (WASAPI on Windows) capture -> DSP chain
//! -> ring buffer -> virtual microphone (VB-CABLE, renamed
//! "WAHBxMic Virtual Microphone") for Discord/OBS.
//!
//! Routing safety (v1.1.0, from real user feedback): processed audio is
//! NEVER sent to the default speakers by default — that caused feedback /
//! weird sounds while Discord still used the raw mic. Speakers/headphones
//! only receive audio when the user explicitly enables "Hear myself"
//! monitoring (capped at -12 dB). Without a virtual cable, Start runs
//! processing + meters with the output muted and a clear banner.
//!
//! The input callback downmixes to mono, runs the full DSP chain and pushes
//! into a preallocated ring buffer. The output callback only pops samples.
//! Neither callback allocates after stream start (scratch buffers are
//! preallocated in the closures).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SampleRate, StreamConfig};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::HeapRb;
use serde::Serialize;
use std::sync::{Arc, Mutex};
use wahbxmic_dsp::{Levels, Params, Processor};

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct DeviceList {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub default_input: Option<String>,
    pub default_output: Option<String>,
    pub vb_cable_input: Option<String>,
    pub vb_cable_output: Option<String>,
    /// Virtual cable present (either original CABLE names or renamed).
    pub virtual_mic_installed: bool,
    /// Endpoints already renamed to WAHBxMic.
    pub virtual_mic_named: bool,
    /// Exact name to choose as microphone in Discord/OBS, if installed.
    pub discord_mic_name: Option<String>,
}

/// Render side of the virtual cable: "CABLE Input (...)" before renaming,
/// "WAHBxMic (...)" after. Never matches the capture side.
pub fn is_virtual_render(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("cable input") || (n.starts_with("wahbxmic") && !n.contains("virtual microphone"))
}

/// Capture side: "CABLE Output (...)" or "WAHBxMic Virtual Microphone (...)".
pub fn is_virtual_capture(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("cable output") || n.contains("wahbxmic virtual microphone")
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EngineStatus {
    pub running: bool,
    pub input_name: Option<String>,
    pub output_name: Option<String>,
    pub sample_rate: u32,
    pub rnnoise_active: bool,
    pub warning: Option<String>,
    pub error: Option<String>,
    pub virtual_mic_installed: bool,
    pub discord_mic_name: Option<String>,
    pub monitor_enabled: bool,
    /// True when processing runs but nothing audible is routed anywhere
    /// (no virtual cable and monitoring off) — by design, no feedback.
    pub output_muted: bool,
}

#[derive(Default)]
pub struct Measure {
    pub collecting: bool,
    pub sum_sq: f64,
    pub count: u64,
    pub peak: f32,
    pub min_block_rms: f32,
    pub speech_sum_sq: f64,
    pub speech_count: u64,
}

impl Measure {
    fn reset(&mut self) {
        *self = Measure {
            collecting: true,
            min_block_rms: f32::MAX,
            ..Default::default()
        };
    }
}

/// cpal streams are kept alive here; dropping them stops audio.
/// They are only created/dropped on Tauri command threads, never shared.
struct Streams {
    _input: cpal::Stream,
    _output: Option<cpal::Stream>,
    _monitor: Option<cpal::Stream>,
}
// SAFETY: cpal's WASAPI/ALSA streams may be moved between threads; we never
// call methods on them concurrently (the Mutex serializes access, and the
// only operation after creation is drop).
unsafe impl Send for Streams {}

pub struct Engine {
    streams: Mutex<Option<Streams>>,
    pub params: Arc<Mutex<Params>>,
    pub levels: Arc<Mutex<Levels>>,
    pub status: Arc<Mutex<EngineStatus>>,
    pub measure: Arc<Mutex<Measure>>,
    processor: Arc<Mutex<Option<Processor>>>,
    /// Master output gain target (0.0 or 1.0); output callbacks ramp
    /// toward it, giving fade-in on Start, fade-out on Stop, and a mute
    /// while Auto Optimize measures.
    gain_target: Arc<Mutex<f32>>,
}

impl Engine {
    pub fn new() -> Self {
        Self {
            streams: Mutex::new(None),
            params: Arc::new(Mutex::new(Params::default())),
            levels: Arc::new(Mutex::new(Levels::default())),
            status: Arc::new(Mutex::new(EngineStatus::default())),
            measure: Arc::new(Mutex::new(Measure::default())),
            processor: Arc::new(Mutex::new(None)),
            gain_target: Arc::new(Mutex::new(0.0)),
        }
    }

    pub fn set_params(&self, params: Params) {
        *self.params.lock().unwrap() = params.clone();
        if let Some(proc) = self.processor.lock().unwrap().as_mut() {
            proc.set_params(params);
        }
    }

    pub fn stop(&self) {
        // Fade out before dropping streams so Stop never clicks.
        let was_running = self.status.lock().unwrap().running;
        *self.gain_target.lock().unwrap() = 0.0;
        if was_running {
            std::thread::sleep(std::time::Duration::from_millis(180));
        }
        *self.streams.lock().unwrap() = None;
        *self.processor.lock().unwrap() = None;
        let mut st = self.status.lock().unwrap();
        st.running = false;
        st.rnnoise_active = false;
    }

    pub fn start(
        &self,
        input_name: Option<String>,
        monitor_name: Option<String>,
        monitor_enabled: bool,
    ) -> Result<EngineStatus, String> {
        self.stop();
        let host = cpal::default_host();
        let devices = list_devices();
        let virtual_installed = devices.virtual_mic_installed;

        // Never capture from the virtual mic itself (feedback loop);
        // fall back to the default real microphone.
        let wanted_input = input_name.filter(|n| !is_virtual_capture(n));
        let input = pick_device(
            host.input_devices().map_err(|e| e.to_string())?,
            wanted_input.as_deref(),
        )
        .or_else(|| {
            host.default_input_device()
                .filter(|d| d.name().map(|n| !is_virtual_capture(&n)).unwrap_or(false))
        })
        .ok_or("No microphone found. Connect a mic and press Refresh in Devices.")?;

        // Processed audio routes ONLY to the virtual cable. Speakers /
        // headphones are a separate, opt-in, gain-capped monitor.
        let virtual_device = devices
            .vb_cable_input
            .as_ref()
            .and_then(|name| pick_device(host.output_devices().ok()?, Some(name)));
        let monitor_device = if monitor_enabled {
            let wanted = monitor_name.filter(|n| !is_virtual_render(n));
            pick_device(
                host.output_devices().map_err(|e| e.to_string())?,
                wanted.as_deref(),
            )
            .filter(|d| d.name().map(|n| !is_virtual_render(&n)).unwrap_or(false))
            .or_else(|| {
                host.default_output_device()
                    .filter(|d| d.name().map(|n| !is_virtual_render(&n)).unwrap_or(false))
            })
        } else {
            None
        };
        let output_muted = virtual_device.is_none() && monitor_device.is_none();
        // Config is driven by whichever sink exists; with no sink we still
        // process at the mic rate for meters/Test Studio.
        let in_name = input.name().unwrap_or_else(|_| "Microphone".into());
        let (in_cfg, in_fmt) = pick_config(&input, true)?;
        let in_rate = in_cfg.sample_rate.0;
        let in_channels = in_cfg.channels as usize;
        // Virtual sink config (primary). Monitor gets its own config/ring.
        let virtual_cfg = match &virtual_device {
            Some(d) => Some(pick_config(d, false)?),
            None => None,
        };
        let monitor_cfg = match &monitor_device {
            Some(d) => Some(pick_config(d, false)?),
            None => None,
        };
        let out_rate = virtual_cfg
            .as_ref()
            .map(|(c, _)| c.sample_rate.0)
            .unwrap_or(in_rate);
        let out_name = if let Some(d) = &virtual_device {
            d.name()
                .unwrap_or_else(|_| "WAHBxMic Virtual Microphone".into())
        } else if let Some(d) = &monitor_device {
            format!(
                "Monitor only: {}",
                d.name().unwrap_or_else(|_| "Output".into())
            )
        } else {
            "Muted (no virtual microphone yet)".into()
        };

        let params = self.params.lock().unwrap().clone();
        let mut processor = Processor::new(in_rate);
        processor.set_params(params);
        let rnnoise_active = processor.rnnoise_active();
        *self.processor.lock().unwrap() = Some(processor);

        // ~120 ms ring buffers: enough to absorb scheduling jitter,
        // small enough that latency stays low and stale audio cannot pile up.
        let rb = HeapRb::<f32>::new(((out_rate as usize) / 8).max(4096));
        let (mut producer, consumer) = rb.split();
        let monitor_rate = monitor_cfg
            .as_ref()
            .map(|(c, _)| c.sample_rate.0)
            .unwrap_or(out_rate);
        let rb2 = HeapRb::<f32>::new(((monitor_rate as usize) / 8).max(4096));
        let (mut monitor_producer, monitor_consumer) = rb2.split();
        let has_virtual = virtual_device.is_some();
        let has_monitor = monitor_device.is_some();

        let status_err = self.status.clone();
        let err_fn = move |err: cpal::StreamError| {
            if let Ok(mut st) = status_err.lock() {
                st.error = Some(format!(
                    "Audio device error: {err}. Check the mic connection, then press Start again."
                ));
                st.running = false;
            }
        };

        // ---- input stream ----
        let proc = self.processor.clone();
        let levels = self.levels.clone();
        let measure = self.measure.clone();
        let mut mono: Vec<f32> = Vec::with_capacity(8192);
        let mut resampled: Vec<f32> = Vec::with_capacity(8192);
        let mut phase: f64 = 0.0;
        let mut prev_sample: f32 = 0.0;
        let step = in_rate as f64 / out_rate as f64;

        let mut on_input = move |data: &[f32]| {
            mono.clear();
            for frame in data.chunks_exact(in_channels.max(1)) {
                mono.push(frame.iter().sum::<f32>() / frame.len() as f32);
            }
            if let Ok(mut guard) = proc.lock() {
                if let Some(p) = guard.as_mut() {
                    p.process_block(&mut mono);
                    if let Ok(mut lv) = levels.try_lock() {
                        *lv = p.levels();
                    }
                }
            }
            if let Ok(mut m) = measure.try_lock() {
                if m.collecting && !mono.is_empty() {
                    let block_rms =
                        (mono.iter().map(|x| x * x).sum::<f32>() / mono.len() as f32).sqrt();
                    m.min_block_rms = m.min_block_rms.min(block_rms);
                    for &s in mono.iter() {
                        m.sum_sq += (s as f64) * (s as f64);
                        m.count += 1;
                        m.peak = m.peak.max(s.abs());
                    }
                    if block_rms > m.min_block_rms * 3.0 {
                        for &s in mono.iter() {
                            m.speech_sum_sq += (s as f64) * (s as f64);
                            m.speech_count += 1;
                        }
                    }
                }
            }
            // Linear resample to the output rate when they differ.
            let to_push: &[f32] = if in_rate == out_rate {
                &mono
            } else {
                resampled.clear();
                let mut i = phase;
                while (i as usize) < mono.len() {
                    let idx = i as usize;
                    let frac = (i - idx as f64) as f32;
                    let a = if idx == 0 { prev_sample } else { mono[idx - 1] };
                    let b = mono[idx];
                    resampled.push(a + (b - a) * frac);
                    i += step;
                }
                phase = i - mono.len() as f64;
                if let Some(&last) = mono.last() {
                    prev_sample = last;
                }
                &resampled
            };
            // Push to each active sink; never block the mic callback.
            // If a ring is full the newest samples are dropped and the
            // consumer re-primes, bounding latency instead of crackling
            // through stale audio.
            if has_virtual {
                let _ = producer.push_slice(to_push);
            }
            if has_monitor {
                // Monitor ring is fed at the same rate; the monitor
                // callback resamples by repetition/skip if rates differ
                // (monitor is for hearing yourself, capped and optional).
                let _ = monitor_producer.push_slice(to_push);
            }
        };

        let input_stream = build_input(
            &input,
            &in_cfg,
            in_fmt,
            move |data| on_input(data),
            err_fn.clone(),
        )?;

        // ---- output streams (virtual mic + optional monitor) ----
        *self.gain_target.lock().unwrap() = 0.0; // fade in from silence
        let make_output = |device: &cpal::Device,
                           cfg: &StreamConfig,
                           fmt: SampleFormat,
                           mut consumer: ringbuf::HeapCons<f32>,
                           cap: f32,
                           gain_target: Arc<Mutex<f32>>,
                           err: Box<dyn FnMut(cpal::StreamError) + Send>|
         -> Result<cpal::Stream, String> {
            let channels = cfg.channels as usize;
            let rate = cfg.sample_rate.0 as f32;
            let alpha = 1.0 - (-1.0f32 / (0.08 * rate)).exp(); // ~80 ms fade
            let prime = (rate as usize / 50).max(128); // 20 ms before playing
            let mut scratch: Vec<f32> = vec![0.0; 8192];
            let mut gain: f32 = 0.0;
            let mut primed = false;
            build_output(
                device,
                cfg,
                fmt,
                move |data: &mut [f32]| {
                    let frames = data.len() / channels.max(1);
                    if scratch.len() < frames {
                        scratch.resize(frames, 0.0);
                    }
                    if !primed {
                        if consumer.occupied_len() >= prime {
                            primed = true;
                        } else {
                            for s in data.iter_mut() {
                                *s = 0.0;
                            }
                            return;
                        }
                    }
                    let got = consumer.pop_slice(&mut scratch[..frames]);
                    if got == 0 {
                        primed = false; // underrun: silence + re-prime
                    }
                    let target = gain_target.try_lock().map(|g| *g).unwrap_or(gain) * cap;
                    for (i, frame) in data.chunks_exact_mut(channels.max(1)).enumerate() {
                        gain += (target - gain) * alpha;
                        let s = if i < got { scratch[i] * gain } else { 0.0 };
                        for ch in frame.iter_mut() {
                            *ch = s;
                        }
                    }
                },
                err,
            )
        };

        let err_box =
            |status: Arc<Mutex<EngineStatus>>| -> Box<dyn FnMut(cpal::StreamError) + Send> {
                Box::new(move |err: cpal::StreamError| {
                    if let Ok(mut st) = status.lock() {
                        st.error = Some(format!(
                        "Audio device error: {err}. Check the mic connection, then press Start again."
                    ));
                        st.running = false;
                    }
                })
            };

        let output_stream = match (&virtual_device, &virtual_cfg) {
            (Some(d), Some((cfg, fmt))) => Some(make_output(
                d,
                cfg,
                *fmt,
                consumer,
                1.0,
                self.gain_target.clone(),
                err_box(self.status.clone()),
            )?),
            _ => None,
        };
        // Monitor is capped at -12 dB: loud enough to hear yourself with
        // headphones, too quiet to howl through speakers.
        let monitor_stream = match (&monitor_device, &monitor_cfg) {
            (Some(d), Some((cfg, fmt))) => Some(make_output(
                d,
                cfg,
                *fmt,
                monitor_consumer,
                0.25,
                self.gain_target.clone(),
                err_box(self.status.clone()),
            )?),
            _ => None,
        };

        input_stream.play().map_err(|e| e.to_string())?;
        if let Some(s) = &output_stream {
            s.play().map_err(|e| e.to_string())?;
        }
        if let Some(s) = &monitor_stream {
            s.play().map_err(|e| e.to_string())?;
        }
        *self.streams.lock().unwrap() = Some(Streams {
            _input: input_stream,
            _output: output_stream,
            _monitor: monitor_stream,
        });
        *self.gain_target.lock().unwrap() = 1.0; // fade in

        let warning = if in_rate != wahbxmic_dsp::RNNOISE_RATE {
            Some(format!(
                "Mic is running at {in_rate} Hz, so RNNoise AI suppression is off (it needs 48000 Hz). \
                 In Windows Sound settings set the mic format to 48000 Hz. EQ/compressor/AGC still work."
            ))
        } else if !virtual_installed {
            Some("No virtual microphone yet: processing and meters run, but Discord still hears your raw mic. \
                  Use \u{201c}Create WAHBxMic microphone\u{201d} on the Dashboard. Output is muted (no speaker feedback) \
                  unless you enable Hear myself with headphones.".into())
        } else {
            None
        };

        let status = EngineStatus {
            running: true,
            input_name: Some(in_name),
            output_name: Some(out_name),
            sample_rate: in_rate,
            rnnoise_active,
            warning,
            error: None,
            virtual_mic_installed: virtual_installed,
            discord_mic_name: devices.discord_mic_name.clone(),
            monitor_enabled,
            output_muted,
        };
        *self.status.lock().unwrap() = status.clone();
        Ok(status)
    }

    pub fn start_measure(&self) {
        // Mute routed/monitor audio while measuring: no weird sounds,
        // and Discord does not hear the calibration.
        *self.gain_target.lock().unwrap() = 0.0;
        self.measure.lock().unwrap().reset();
    }

    /// Returns (noise_floor_db, peak_db, speech_rms_db) from the measurement.
    pub fn finish_measure(&self) -> Result<(f32, f32, f32), String> {
        if self.status.lock().unwrap().running {
            *self.gain_target.lock().unwrap() = 1.0; // fade back in
        }
        let mut m = self.measure.lock().unwrap();
        m.collecting = false;
        if m.count < 4_800 {
            return Err("Not enough audio captured. Press Start processing first, stay silent 1s, then speak normally.".into());
        }
        let noise_db = wahbxmic_dsp::lin_to_db(m.min_block_rms);
        let peak_db = wahbxmic_dsp::lin_to_db(m.peak);
        let speech_db = if m.speech_count > 0 {
            wahbxmic_dsp::lin_to_db((m.speech_sum_sq / m.speech_count as f64).sqrt() as f32)
        } else {
            wahbxmic_dsp::lin_to_db((m.sum_sq / m.count as f64).sqrt() as f32)
        };
        Ok((noise_db, peak_db, speech_db))
    }
}

fn pick_device<I: Iterator<Item = cpal::Device>>(
    devices: I,
    wanted: Option<&str>,
) -> Option<cpal::Device> {
    let wanted = wanted?;
    devices
        .into_iter()
        .find(|d| d.name().map(|n| n == wanted).unwrap_or(false))
}

/// Prefer 48 kHz (RNNoise) + float samples; fall back to the device default.
fn pick_config(device: &cpal::Device, input: bool) -> Result<(StreamConfig, SampleFormat), String> {
    let ranges: Vec<cpal::SupportedStreamConfigRange> = if input {
        device
            .supported_input_configs()
            .map(|c| c.collect())
            .unwrap_or_default()
    } else {
        device
            .supported_output_configs()
            .map(|c| c.collect())
            .unwrap_or_default()
    };
    {
        let configs = ranges;
        let mut best: Option<(i32, StreamConfig, SampleFormat)> = None;
        for range in configs {
            if range.min_sample_rate().0 > 48_000 || range.max_sample_rate().0 < 48_000 {
                continue;
            }
            let mut score = 0;
            if range.sample_format() == SampleFormat::F32 {
                score += 4;
            }
            if range.channels() == 1 {
                score += 2;
            } else if range.channels() == 2 {
                score += 1;
            }
            let cfg = range.with_sample_rate(SampleRate(48_000));
            if best.as_ref().map(|(s, _, _)| score > *s).unwrap_or(true) {
                best = Some((score, cfg.config(), cfg.sample_format()));
            }
        }
        if let Some((_, cfg, fmt)) = best {
            return Ok((cfg, fmt));
        }
    }
    let default = if input {
        device.default_input_config()
    } else {
        device.default_output_config()
    }
    .map_err(|e| e.to_string())?;
    Ok((default.config(), default.sample_format()))
}

fn build_input<F, E>(
    device: &cpal::Device,
    cfg: &StreamConfig,
    fmt: SampleFormat,
    mut cb: F,
    err: E,
) -> Result<cpal::Stream, String>
where
    F: FnMut(&[f32]) + Send + 'static,
    E: FnMut(cpal::StreamError) + Send + Clone + 'static,
{
    let stream = match fmt {
        SampleFormat::F32 => device.build_input_stream(cfg, move |d: &[f32], _| cb(d), err, None),
        SampleFormat::I16 => {
            let mut buf: Vec<f32> = Vec::with_capacity(8192);
            device.build_input_stream(
                cfg,
                move |d: &[i16], _| {
                    buf.clear();
                    buf.extend(d.iter().map(|s| *s as f32 / 32768.0));
                    cb(&buf);
                },
                err,
                None,
            )
        }
        SampleFormat::U16 => {
            let mut buf: Vec<f32> = Vec::with_capacity(8192);
            device.build_input_stream(
                cfg,
                move |d: &[u16], _| {
                    buf.clear();
                    buf.extend(d.iter().map(|s| (*s as f32 - 32768.0) / 32768.0));
                    cb(&buf);
                },
                err,
                None,
            )
        }
        other => return Err(format!("Unsupported mic sample format: {other:?}")),
    };
    stream.map_err(|e| e.to_string())
}

fn build_output<F>(
    device: &cpal::Device,
    cfg: &StreamConfig,
    fmt: SampleFormat,
    mut cb: F,
    mut err: Box<dyn FnMut(cpal::StreamError) + Send>,
) -> Result<cpal::Stream, String>
where
    F: FnMut(&mut [f32]) + Send + 'static,
{
    let stream = match fmt {
        SampleFormat::F32 => {
            device.build_output_stream(cfg, move |d: &mut [f32], _| cb(d), move |e| err(e), None)
        }
        SampleFormat::I16 => {
            let mut buf: Vec<f32> = vec![0.0; 8192];
            device.build_output_stream(
                cfg,
                move |d: &mut [i16], _| {
                    if buf.len() < d.len() {
                        buf.resize(d.len(), 0.0);
                    }
                    cb(&mut buf[..d.len()]);
                    for (dst, src) in d.iter_mut().zip(buf.iter()) {
                        *dst = (src.clamp(-1.0, 1.0) * 32767.0) as i16;
                    }
                },
                move |e| err(e),
                None,
            )
        }
        SampleFormat::U16 => {
            let mut buf: Vec<f32> = vec![0.0; 8192];
            device.build_output_stream(
                cfg,
                move |d: &mut [u16], _| {
                    if buf.len() < d.len() {
                        buf.resize(d.len(), 0.0);
                    }
                    cb(&mut buf[..d.len()]);
                    for (dst, src) in d.iter_mut().zip(buf.iter()) {
                        *dst = ((src.clamp(-1.0, 1.0) * 32767.0) + 32768.0) as u16;
                    }
                },
                move |e| err(e),
                None,
            )
        }
        other => return Err(format!("Unsupported output sample format: {other:?}")),
    };
    stream.map_err(|e| e.to_string())
}

pub fn list_devices() -> DeviceList {
    let host = cpal::default_host();
    fn names<I: Iterator<Item = cpal::Device>>(iter: Option<I>) -> Vec<String> {
        match iter {
            Some(devices) => devices.filter_map(|d| d.name().ok()).collect(),
            None => Vec::new(),
        }
    }
    let inputs = names(host.input_devices().ok());
    let outputs = names(host.output_devices().ok());
    let vb_cable_input = outputs.iter().find(|n| is_virtual_render(n)).cloned();
    let vb_cable_output = inputs.iter().find(|n| is_virtual_capture(n)).cloned();
    let virtual_mic_named = vb_cable_output
        .as_ref()
        .map(|n| n.to_lowercase().contains("wahbxmic"))
        .unwrap_or(false);
    DeviceList {
        virtual_mic_installed: vb_cable_input.is_some() && vb_cable_output.is_some(),
        virtual_mic_named,
        discord_mic_name: vb_cable_output.clone(),
        vb_cable_input,
        vb_cable_output,
        default_input: host.default_input_device().and_then(|d| d.name().ok()),
        default_output: host.default_output_device().and_then(|d| d.name().ok()),
        inputs,
        outputs,
    }
}
