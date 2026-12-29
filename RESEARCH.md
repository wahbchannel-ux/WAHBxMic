# WAHBxMic — technical research & decisions

## Noise suppression: RNNoise vs DeepFilterNet vs WebRTC

| Option | Quality | CPU | Integration | Verdict |
|---|---|---|---|---|
| **RNNoise** (Xiph/Mozilla) via `nnnoiseless` 0.5 (pure-Rust port, BSD-3) | Very good on fan/keyboard/room noise, natural voice | ~1–2% of one core, 10 ms frames at 48 kHz | Single crate, ~85 KB model compiled in, no C toolchain | **Chosen** |
| DeepFilterNet3 | Best quality, especially very low SNR | Heavier; needs tract/ONNX runtime | No maintained pure-Rust binding; large model + runtime | Documented upgrade path if a Rust binding matures |
| WebRTC Audio Processing | Excellent echo cancellation, mediocre noise suppression vs RNNoise | Low | C++ build, complex FFI | Rejected for suppression; revisit only for AEC |

Levels map to RNNoise dry/wet mix (Natural 55%, Balanced 85%, Strong/Maximum
100%) plus a tighter noise gate at Maximum — measured behaviour, not labels.
Unit test `rnnoise_reduces_white_noise` verifies real attenuation in CI.

## Audio I/O: cpal (WASAPI)

`cpal` 0.15 uses WASAPI shared mode on Windows — no exclusive-mode lockouts,
works alongside Discord/OBS. The engine prefers a 48 kHz float config so
RNNoise can run; otherwise it falls back to the device default, resamples
linearly to the output rate, and the UI states plainly that AI suppression is
off. Capture callback: downmix → DSP → preallocated ring buffer (`ringbuf`).
Output callback only pops samples. No allocation in either callback after start.

## DSP chain order

DC removal → high-pass (rumble/plosives) → RNNoise → noise gate (gentle floor,
never digital silence between words) → 5-band peaking EQ → de-esser
(sibilance detector ducking) → compressor → AGC (slow, ±18 dB clamp) →
soft-knee limiter at −0.3 dBFS. Suppression before EQ/compression so the
dynamics stages react to voice, not to fan noise.

## Virtual microphone

A custom Windows virtual audio driver must be signed through Microsoft's
attestation/WHQL process (EV certificate, Partner Center) — not feasible for
an indie release, and shipping an unsigned driver would require disabling
Windows security, which we refuse to do. **VB-CABLE** (VB-Audio) is a free,
properly signed virtual cable used by exactly this class of app: WAHBxMic
writes processed audio to *CABLE Input*, other apps record from *CABLE Output*.
The app auto-detects it, auto-selects it as output, and explains the setup
in the Devices page. A signed custom driver remains a future option.

## Stack: Rust + Tauri 2 + React

Tauri 2 gives a small native binary with a WebView2 UI (vs Electron's ~150 MB),
NSIS installer support, and Rust owning all real-time audio. React + TypeScript
+ Vite for the frontend; state is local (localStorage), no telemetry.

## Installer

NSIS only (`bundle.targets: ["nsis"]`), per-user install, no admin prompt.
GitHub Actions builds on `windows-latest` and publishes a single asset named
`WAHBxMic-Setup.exe`. Unsigned for now → SmartScreen "More info → Run anyway",
documented in the README and release notes. No MSI, per product requirement.
