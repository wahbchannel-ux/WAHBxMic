# WAHBxMic 🎙️

**AI-powered microphone enhancement for Windows** — makes cheap laptop microphones
sound clean and professional in Discord, OBS, Zoom, Teams and games.

Built with **Rust + Tauri 2 + React**. The real-time audio engine is pure Rust:
[RNNoise](https://github.com/xiph/rnnoise) AI noise suppression (via the pure-Rust
`nnnoiseless` port), 5-band parametric EQ, compressor, de-esser, automatic gain
control, noise gate, high-pass filter and limiter — all processed locally.
No accounts, no telemetry, your audio never leaves your PC.

![WAHBxMic icon](src-tauri/icons/128x128.png)


> **Sounds muffled or robotic?** Your laptop probably already removes
> noise by itself (Windows audio enhancements / Realtek / Intel). Stacking
> a second full noise remover on top dulls the voice. Use the
> **Clean Laptop Mic** preset (the default since v1.2.0): suppression
> backs off automatically while you speak and only works hard between
> words, with no gate or AGC. Auto Optimize also stays transparent when
> it measures an already-clean mic. Save Strong/Maximum for genuinely
> noisy rooms.

## Download

Grab **WAHBxMic-Setup.exe** from the [Releases](../../releases) page and run it.
Windows SmartScreen may warn because the installer is not code-signed yet:
click **More info → Run anyway**.

## Setup for Discord / OBS (WAHBxMic virtual microphone)

WAHBxMic gives you a real selectable microphone named
**"WAHBxMic Virtual Microphone"**. Under the hood it is **VB-CABLE**, a free
signed virtual audio cable, renamed for WAHBxMic — Windows blocks unsigned
custom drivers, so this is the safe, legitimate route. The app walks you
through it with a live 3-step checklist on the Dashboard:

1. Click **Create WAHBxMic microphone**. If VB-CABLE is not installed yet,
   the official vb-audio.com page opens: download it, run
   `VBCABLE_Setup_x64.exe` as administrator, install, restart Windows,
   then press **Recheck** in WAHBxMic.
2. Click **Create WAHBxMic microphone** again and accept the Windows
   administrator prompt. WAHBxMic renames the cable endpoints (original
   names are backed up; **Restore original name** undoes it) and briefly
   restarts Windows audio.
3. In Windows Sound settings, set your real microphone format to
   **48000 Hz** (required for RNNoise AI suppression).
4. Press **Start processing**, then in Discord / OBS / Zoom select
   microphone = **WAHBxMic Virtual Microphone** (restart Discord if it was
   already open).
5. Hit **Auto Optimize**, stay silent 1 second, then speak — WAHBxMic
   measures your room and mic and configures itself. Output is muted while
   it measures, so no weird sounds.

**No feedback by design:** processed audio goes only to the virtual
microphone, never to your speakers. "Hear myself" monitoring is off by
default, capped at low volume, and meant for headphones. Without the
virtual cable installed, Start still runs processing and meters, but the
output stays muted and the app tells you Discord still hears your raw mic
until setup is finished.

## Features

- **AI noise suppression** — RNNoise, 4 levels (Natural / Balanced / Strong / Maximum):
  fan noise, keyboard, room noise, hiss.
- **Auto Optimize** — measures your noise floor, speech level and peaks, then
  sets suppression, gate, EQ and compression for your actual mic.
- **10 presets** — Professional Studio, Podcast, Streaming, Gaming, Discord,
  Meeting, Natural, Deep, Clear, Laptop Mic Boost (+ your own custom presets).
- **Full manual control** — EQ (100 Hz–8 kHz), compressor (threshold / ratio /
  attack / release / makeup), de-esser, AGC, gate, high-pass.
- **Test Studio** — live waveform, input/output meters, noise floor, clipping detection.
- **Instant bypass** — one switch back to the raw microphone.
- Premium black/purple interface with subtle animated snow (toggleable).

## Honest limitations

- RNNoise needs a **48 kHz** microphone; at other rates the app tells you and
  the rest of the chain (EQ/comp/AGC) still runs.
- The virtual microphone is VB-CABLE renamed to WAHBxMic, not a custom signed driver (see RESEARCH.md). Renaming needs one administrator prompt and briefly restarts Windows audio; it is fully reversible from inside the app.
- The installer is unsigned, so SmartScreen shows a warning on first run.
- A cheap mic has physical limits — WAHBxMic cleans the signal, it cannot
  invent detail the hardware never captured.

## Build from source

Requirements: Rust stable, Node 20+, and on Windows the MSVC build tools +
WebView2 (preinstalled on Windows 11).

```bash
npm install
npm run tauri dev        # develop
cargo test -p wahbxmic-dsp   # DSP unit tests
npm run tauri build -- --bundles nsis   # produces the NSIS Setup.exe
```

Releases are built by GitHub Actions (`.github/workflows/release.yml`):
pushing a `v*` tag builds on `windows-latest`, runs the DSP tests, packages the
NSIS installer and publishes it as **WAHBxMic-Setup.exe** on GitHub Releases.
There is intentionally **no MSI** build.

## Project structure

```
crates/dsp/     Pure-Rust DSP chain + unit tests (no audio I/O)
src-tauri/      Tauri 2 app: cpal/WASAPI engine, commands, NSIS bundling
src/            React + TypeScript frontend
.github/        CI + release workflows
```

## License

MIT — see [LICENSE](LICENSE). RNNoise model via `nnnoiseless` (BSD-3-Clause).
