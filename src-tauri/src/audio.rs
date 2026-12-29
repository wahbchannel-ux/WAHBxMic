//! Real-time audio engine: cpal (WASAPI on Windows) capture -> DSP chain
//! -> ring buffer -> output device (VB-CABLE "CABLE Input" for Discord/OBS).
//!
//! The input callback downmixes to mono, runs the full DSP chain and pushes
//! into a preallocated ring buffer. The output callback only pops samples.
//! Neither callback allocates after stream start (scratch buffers are
//! preallocated in the closures).

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, SampleRate, StreamConfig};
use ringbuf::traits::{Consumer, Producer, Split};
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
    _output: cpal::Stream,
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
        }
    }

    pub fn set_params(&self, params: Params) {
        *self.params.lock().unwrap() = params.clone();
        if let Some(proc) = self.processor.lock().unwrap().as_mut() {
            proc.set_params(params);
        }
    }

    pub fn stop(&self) {
        *self.streams.lock().unwrap() = None;
        *self.processor.lock().unwrap() = None;
        let mut st = self.status.lock().unwrap();
        st.running = false;
        st.rnnoise_active = false;
    }

    pub fn start(
        &self,
        input_name: Option<String>,
        output_name: Option<String>,
    ) -> Result<EngineStatus, String> {
        self.stop();
        let host = cpal::default_host();
        let devices = list_devices();

        let input = pick_device(
            host.input_devices().map_err(|e| e.to_string())?,
            input_name.as_deref(),
        )
        .or_else(|| host.default_input_device())
        .ok_or("No microphone found. Connect a mic and press Refresh in Devices.")?;
        // Auto-suggest VB-CABLE as the output so Discord/OBS can pick up the
        // processed signal as "CABLE Output".
        let wanted_output = output_name
            .clone()
            .or_else(|| devices.vb_cable_input.clone());
        let output = pick_device(
            host.output_devices().map_err(|e| e.to_string())?,
            wanted_output.as_deref(),
        )
        .or_else(|| host.default_output_device())
        .ok_or("No output device found.")?;

        let in_name = input.name().unwrap_or_else(|_| "Microphone".into());
        let out_name = output.name().unwrap_or_else(|_| "Output".into());
        let (in_cfg, in_fmt) = pick_config(&input, true)?;
        let (out_cfg, out_fmt) = pick_config(&output, false)?;
        let in_rate = in_cfg.sample_rate.0;
        let out_rate = out_cfg.sample_rate.0;
        let in_channels = in_cfg.channels as usize;
        let out_channels = out_cfg.channels as usize;

        let params = self.params.lock().unwrap().clone();
        let mut processor = Processor::new(in_rate);
        processor.set_params(params);
        let rnnoise_active = processor.rnnoise_active();
        *self.processor.lock().unwrap() = Some(processor);

        // ~0.5 s of mono audio at the output rate.
        let rb = HeapRb::<f32>::new((out_rate as usize / 2).max(4096));
        let (mut producer, mut consumer) = rb.split();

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
            // Drop oldest audio rather than blocking the mic callback.
            let _ = producer.push_slice(to_push);
        };

        let input_stream = build_input(
            &input,
            &in_cfg,
            in_fmt,
            move |data| on_input(data),
            err_fn.clone(),
        )?;

        // ---- output stream ----
        let mut scratch: Vec<f32> = vec![0.0; 8192];
        let mut on_output = move |data: &mut [f32]| {
            let frames = data.len() / out_channels.max(1);
            if scratch.len() < frames {
                scratch.resize(frames, 0.0);
            }
            let got = consumer.pop_slice(&mut scratch[..frames]);
            for (i, frame) in data.chunks_exact_mut(out_channels.max(1)).enumerate() {
                let s = if i < got { scratch[i] } else { 0.0 };
                for ch in frame.iter_mut() {
                    *ch = s;
                }
            }
        };
        let output_stream = build_output(
            &output,
            &out_cfg,
            out_fmt,
            move |data| on_output(data),
            err_fn,
        )?;

        input_stream.play().map_err(|e| e.to_string())?;
        output_stream.play().map_err(|e| e.to_string())?;
        *self.streams.lock().unwrap() = Some(Streams {
            _input: input_stream,
            _output: output_stream,
        });

        let warning = if in_rate != wahbxmic_dsp::RNNOISE_RATE {
            Some(format!(
                "Mic is running at {in_rate} Hz, so RNNoise AI suppression is off (it needs 48000 Hz). \
                 In Windows Sound settings set the mic format to 48000 Hz. EQ/compressor/AGC still work."
            ))
        } else if devices.vb_cable_input.is_none() {
            Some("VB-CABLE not detected: processed audio plays to the selected output, but Discord/OBS \
                  cannot select it as a mic until VB-CABLE is installed (free, vb-audio.com).".into())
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
        };
        *self.status.lock().unwrap() = status.clone();
        Ok(status)
    }

    pub fn start_measure(&self) {
        self.measure.lock().unwrap().reset();
    }

    /// Returns (noise_floor_db, peak_db, speech_rms_db) from the measurement.
    pub fn finish_measure(&self) -> Result<(f32, f32, f32), String> {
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

fn build_output<F, E>(
    device: &cpal::Device,
    cfg: &StreamConfig,
    fmt: SampleFormat,
    mut cb: F,
    err: E,
) -> Result<cpal::Stream, String>
where
    F: FnMut(&mut [f32]) + Send + 'static,
    E: FnMut(cpal::StreamError) + Send + Clone + 'static,
{
    let stream = match fmt {
        SampleFormat::F32 => {
            device.build_output_stream(cfg, move |d: &mut [f32], _| cb(d), err, None)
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
                err,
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
                err,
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
    DeviceList {
        vb_cable_input: outputs
            .iter()
            .find(|n| n.to_lowercase().contains("cable input"))
            .cloned(),
        vb_cable_output: inputs
            .iter()
            .find(|n| n.to_lowercase().contains("cable output"))
            .cloned(),
        default_input: host.default_input_device().and_then(|d| d.name().ok()),
        default_output: host.default_output_device().and_then(|d| d.name().ok()),
        inputs,
        outputs,
    }
}
