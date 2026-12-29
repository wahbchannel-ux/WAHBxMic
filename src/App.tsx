import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

/* ---------- types mirrored from the Rust DSP crate ---------- */
interface Params {
  bypass: boolean;
  noiseLevel: number; // 0 Natural, 1 Balanced, 2 Strong, 3 Maximum
  noiseEnabled: boolean;
  gateEnabled: boolean;
  gateThresholdDb: number;
  highpassEnabled: boolean;
  highpassHz: number;
  eqEnabled: boolean;
  eqGainsDb: number[];
  compEnabled: boolean;
  compThresholdDb: number;
  compRatio: number;
  compAttackMs: number;
  compReleaseMs: number;
  compMakeupDb: number;
  deesserEnabled: boolean;
  deesserAmount: number;
  agcEnabled: boolean;
  agcTargetDb: number;
  outputGainDb: number;
}
interface Levels {
  inputRmsDb: number; inputPeakDb: number;
  outputRmsDb: number; outputPeakDb: number;
  noiseFloorDb: number; clipping: boolean;
  rnnoiseActive: boolean; voiceActive: boolean;
}
interface DeviceList {
  inputs: string[]; outputs: string[];
  defaultInput: string | null; defaultOutput: string | null;
  vbCableInput: string | null; vbCableOutput: string | null;
  virtualMicInstalled: boolean; virtualMicNamed: boolean;
  discordMicName: string | null;
}
interface EngineStatus {
  running: boolean; inputName: string | null; outputName: string | null;
  sampleRate: number; rnnoiseActive: boolean;
  warning: string | null; error: string | null;
  virtualMicInstalled: boolean; discordMicName: string | null;
  monitorEnabled: boolean; outputMuted: boolean;
}
interface VirtualMicResult { ok: boolean; message: string; }

/* Default = "Clean Laptop Mic": transparent config for a mic that is
   already clean. Stacking full suppression + gate + AGC + EQ cuts on a
   good laptop mic is what made v1.1.0 sound muffled/robotic. */
const DEFAULT_PARAMS: Params = {
  bypass: false, noiseLevel: 0, noiseEnabled: true,
  gateEnabled: false, gateThresholdDb: -55,
  highpassEnabled: true, highpassHz: 60,
  eqEnabled: true, eqGainsDb: [0, 0, 0, 1, 1],
  compEnabled: true, compThresholdDb: -14, compRatio: 2,
  compAttackMs: 10, compReleaseMs: 180, compMakeupDb: 0.5,
  deesserEnabled: true, deesserAmount: 0.2,
  agcEnabled: false, agcTargetDb: -16, outputGainDb: 0,
};

const NOISE_LEVELS = ["Natural", "Balanced", "Strong", "Maximum"];
const EQ_LABELS = ["100 Hz", "300 Hz", "1 kHz", "3 kHz", "8 kHz"];

/* ---------- presets: real DSP parameter sets, not just names ---------- */
function preset(patch: Partial<Params>): Params {
  return { ...DEFAULT_PARAMS, ...patch, eqGainsDb: patch.eqGainsDb ?? [...DEFAULT_PARAMS.eqGainsDb] };
}
const PRESETS: Record<string, Params> = {
  "Clean Laptop Mic": preset({}),
  "Professional Studio": preset({ noiseLevel: 1, eqGainsDb: [0, -1, 0, 1.5, 2], compThresholdDb: -16, compRatio: 2.5, compMakeupDb: 1.5, deesserAmount: 0.3, highpassHz: 70 }),
  "Podcast Voice": preset({ noiseLevel: 1, eqGainsDb: [1.5, -0.5, 0, 1.5, 1.5], compThresholdDb: -20, compRatio: 3, compMakeupDb: 3, agcEnabled: true, agcTargetDb: -15, deesserAmount: 0.3, highpassHz: 70 }),
  "Streaming Voice": preset({ noiseLevel: 2, eqGainsDb: [0.5, -0.5, 0.5, 2, 2.5], compThresholdDb: -18, compRatio: 3, compMakeupDb: 2.5, agcEnabled: true, deesserAmount: 0.3 }),
  "Discord Voice": preset({ noiseLevel: 1, eqGainsDb: [-0.5, -0.5, 0.5, 2, 2], compThresholdDb: -18, compRatio: 2.5, compMakeupDb: 2, agcEnabled: true, deesserAmount: 0.25 }),
  "Gaming Voice": preset({ noiseLevel: 2, gateEnabled: true, gateThresholdDb: -50, eqGainsDb: [-1, -1, 1, 2.5, 3], compThresholdDb: -16, compRatio: 3, compMakeupDb: 2.5, agcEnabled: true, highpassHz: 90 }),
  "Meeting Voice": preset({ noiseLevel: 1, eqGainsDb: [0, 0, 0.5, 1.5, 1.5], compThresholdDb: -20, compRatio: 2.5, compMakeupDb: 2.5, agcEnabled: true, deesserAmount: 0.25 }),
  "Natural Voice": preset({ eqGainsDb: [0, 0, 0, 0.5, 0.5], deesserAmount: 0.15 }),
  "Deep Voice": preset({ noiseLevel: 1, eqGainsDb: [3.5, 1.5, 0, 0.5, 1], compThresholdDb: -18, compRatio: 2.5, compMakeupDb: 2, highpassHz: 55 }),
  "Clear Voice": preset({ noiseLevel: 1, eqGainsDb: [-1, -1, 0.5, 2.5, 3], compThresholdDb: -18, compRatio: 2.5, compMakeupDb: 2, deesserAmount: 0.35, highpassHz: 80 }),
  "Laptop Mic Boost": preset({ noiseLevel: 2, gateEnabled: true, gateThresholdDb: -52, eqGainsDb: [-1.5, -1, 1, 3, 3.5], compThresholdDb: -22, compRatio: 3.5, compMakeupDb: 5, agcEnabled: true, agcTargetDb: -14, highpassHz: 90 }),
};

type Page = "dashboard" | "enhance" | "presets" | "test" | "devices" | "settings";
const PAGES: { id: Page; label: string; icon: string }[] = [
  { id: "dashboard", label: "Dashboard", icon: "◉" },
  { id: "enhance", label: "Enhancement", icon: "✦" },
  { id: "presets", label: "Presets", icon: "▦" },
  { id: "test", label: "Test Studio", icon: "∿" },
  { id: "devices", label: "Devices", icon: "🎙" },
  { id: "settings", label: "Settings", icon: "⚙" },
];

function load<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key);
    return raw ? (JSON.parse(raw) as T) : fallback;
  } catch { return fallback; }
}

/* ---------- small components ---------- */
function Snow() {
  const flakes = useMemo(
    () => Array.from({ length: 70 }, (_, i) => ({
      left: (i * 37.7) % 100,
      size: 1.5 + ((i * 13) % 4),
      duration: 11 + ((i * 7) % 14),
      delay: -((i * 3.1) % 18),
      opacity: 0.15 + ((i * 11) % 40) / 100,
      drift: ((i * 17) % 60) - 30,
    })),
    [],
  );
  return (
    <div className="snow" aria-hidden>
      {flakes.map((f, i) => (
        <span key={i} style={{
          left: `${f.left}%`, width: f.size, height: f.size, opacity: f.opacity,
          animationDuration: `${f.duration}s`, animationDelay: `${f.delay}s`,
          ["--drift" as string]: `${f.drift}px`,
        }} />
      ))}
    </div>
  );
}

function Meter({ label, db, peakDb }: { label: string; db: number; peakDb: number }) {
  const pct = Math.max(0, Math.min(100, ((db + 60) / 60) * 100));
  const peakPct = Math.max(0, Math.min(100, ((peakDb + 60) / 60) * 100));
  return (
    <div className="meter">
      <div className="meter-head"><span>{label}</span><span className="mono">{db <= -59 ? "−∞" : db.toFixed(1)} dB</span></div>
      <div className="meter-track">
        <div className="meter-fill" style={{ width: `${pct}%` }} />
        <div className="meter-peak" style={{ left: `${peakPct}%` }} />
      </div>
    </div>
  );
}

function Toggle({ label, value, onChange }: { label: string; value: boolean; onChange: (v: boolean) => void }) {
  return (
    <label className="toggle-row">
      <span>{label}</span>
      <button type="button" className={`switch ${value ? "on" : ""}`} onClick={() => onChange(!value)} aria-pressed={value}>
        <span className="knob" />
      </button>
    </label>
  );
}

function Slider({ label, value, min, max, step, unit, onChange }: {
  label: string; value: number; min: number; max: number; step: number; unit: string;
  onChange: (v: number) => void;
}) {
  return (
    <div className="slider-row">
      <div className="slider-head"><span>{label}</span><span className="mono">{value}{unit}</span></div>
      <input type="range" min={min} max={max} step={step} value={value}
        onChange={(e) => onChange(parseFloat(e.target.value))} />
    </div>
  );
}

/* ---------- app ---------- */
export default function App() {
  const [page, setPage] = useState<Page>("dashboard");
  const [params, setParamsState] = useState<Params>(() => {
    // v1.2 migration: settings saved by v1.1 are the heavy stack that
    // sounded muffled on clean mics — reset once to Clean Laptop Mic.
    if (localStorage.getItem("wahbxmic.paramsVersion") !== "2") {
      localStorage.setItem("wahbxmic.paramsVersion", "2");
      localStorage.setItem("wahbxmic.preset", JSON.stringify("Clean Laptop Mic"));
      return { ...DEFAULT_PARAMS };
    }
    return load("wahbxmic.params", DEFAULT_PARAMS);
  });
  const [activePreset, setActivePreset] = useState<string>(() => load("wahbxmic.preset", "Clean Laptop Mic"));
  const [customPresets, setCustomPresets] = useState<Record<string, Params>>(() => load("wahbxmic.customPresets", {}));
  const [devices, setDevices] = useState<DeviceList | null>(null);
  const [inputName, setInputName] = useState<string>(() => load("wahbxmic.input", ""));
  const [outputName, setOutputName] = useState<string>(() => load("wahbxmic.output", ""));
  const [status, setStatus] = useState<EngineStatus>({
    running: false, inputName: null, outputName: null, sampleRate: 0,
    rnnoiseActive: false, warning: null, error: null,
    virtualMicInstalled: false, discordMicName: null,
    monitorEnabled: false, outputMuted: false,
  });
  const [monitor, setMonitor] = useState<boolean>(() => load("wahbxmic.monitor", false));
  const [levels, setLevels] = useState<Levels>({
    inputRmsDb: -60, inputPeakDb: -60, outputRmsDb: -60, outputPeakDb: -60,
    noiseFloorDb: -60, clipping: false, rnnoiseActive: false, voiceActive: false,
  });
  const [snow, setSnow] = useState<boolean>(() => load("wahbxmic.snow", true));
  const [autoStart, setAutoStart] = useState<boolean>(() => load("wahbxmic.autoStart", false));
  const [busy, setBusy] = useState("");
  const [notice, setNotice] = useState<string | null>(null);
  const [history, setHistory] = useState<number[]>(Array(72).fill(-60));
  const startedRef = useRef(false);

  const applyParams = useCallback((p: Params) => {
    setParamsState(p);
    localStorage.setItem("wahbxmic.params", JSON.stringify(p));
    invoke("set_params", { params: p }).catch(() => {});
  }, []);
  const patch = useCallback((partial: Partial<Params>) => {
    setActivePreset("Custom");
    applyParams({ ...params, ...partial });
  }, [params, applyParams]);

  const refreshDevices = useCallback(async () => {
    try {
      const list = await invoke<DeviceList>("list_devices");
      setDevices(list);
      const isVirtual = (n: string) =>
        n === list.vbCableInput || n === list.vbCableOutput ||
        /cable (input|output)|wahbxmic/i.test(n);
      if ((!inputName || isVirtual(inputName)) && list.defaultInput && !isVirtual(list.defaultInput))
        setInputName(list.defaultInput);
      if (!outputName || isVirtual(outputName))
        setOutputName(list.defaultOutput && !isVirtual(list.defaultOutput) ? list.defaultOutput : "");
    } catch (e) { setNotice(`Could not list devices: ${e}`); }
  }, [inputName, outputName]);

  const start = useCallback(async () => {
    setBusy("start");
    try {
      await invoke("set_params", { params });
      const st = await invoke<EngineStatus>("start_processing", {
        inputName: inputName || null, outputName: outputName || null,
        monitorEnabled: monitor,
      });
      setStatus(st);
      setNotice(st.warning);
    } catch (e) {
      setStatus((s) => ({ ...s, running: false, error: String(e) }));
    } finally { setBusy(""); }
  }, [params, inputName, outputName, monitor]);

  const stop = useCallback(async () => {
    const st = await invoke<EngineStatus>("stop_processing").catch(() => null);
    if (st) setStatus(st);
  }, []);

  const createVirtualMic = async () => {
    if (!devices?.virtualMicInstalled) {
      try {
        const res = await invoke<VirtualMicResult>("open_vb_cable_download");
        setNotice(`${res.message} Steps: 1) Download VB-CABLE (free) 2) Extract, right-click VBCABLE_Setup_x64.exe → Run as administrator → Install 3) Restart Windows 4) Come back and press Recheck.`);
      } catch (e) { setNotice(String(e)); }
      return;
    }
    setBusy("vmic");
    setNotice("Windows will ask for administrator permission. Audio will stop for a few seconds while the WAHBxMic microphone is created…");
    try {
      const res = await invoke<VirtualMicResult>("rename_virtual_mic");
      await refreshDevices();
      setNotice(res.message);
    } catch (e) { setNotice(String(e)); }
    finally { setBusy(""); }
  };

  const restoreVirtualMic = async () => {
    setBusy("vmic");
    try {
      const res = await invoke<VirtualMicResult>("restore_virtual_mic_name");
      await refreshDevices();
      setNotice(res.message);
    } catch (e) { setNotice(String(e)); }
    finally { setBusy(""); }
  };

  const toggleMonitor = (v: boolean) => {
    setMonitor(v);
    localStorage.setItem("wahbxmic.monitor", JSON.stringify(v));
    if (v) setNotice("Hear myself is ON at low volume. Use headphones — with speakers your mic will hear itself and make weird sounds.");
    if (status.running) setNotice("Press Stop, then Start processing again to apply the monitor change.");
  };

  useEffect(() => { refreshDevices(); }, []); // eslint-disable-line react-hooks/exhaustive-deps
  useEffect(() => {
    invoke("set_params", { params }).catch(() => {});
    if (autoStart && !startedRef.current) {
      startedRef.current = true;
      const t = setTimeout(start, 600);
      return () => clearTimeout(t);
    }
  }, []); // eslint-disable-line react-hooks/exhaustive-deps

  // Poll real levels from the Rust engine.
  useEffect(() => {
    const id = setInterval(async () => {
      try {
        const lv = await invoke<Levels>("get_levels");
        setLevels(lv);
        setHistory((h) => [...h.slice(1), lv.inputRmsDb]);
        if (status.running) {
          const st = await invoke<EngineStatus>("get_status");
          if (st.error) setStatus(st);
        }
      } catch { /* engine not ready yet */ }
    }, 90);
    return () => clearInterval(id);
  }, [status.running]);

  const autoOptimize = async () => {
    if (!status.running) { setNotice("Press Start processing first, then Auto Optimize measures your real mic."); return; }
    setBusy("optimize");
    setNotice("Measuring… stay silent 1 second, then speak normally.");
    try {
      await invoke("start_auto_optimize");
      await new Promise((r) => setTimeout(r, 2600));
      const res = await invoke<{ params: Params; noiseFloorDb: number; peakDb: number; speechRmsDb: number }>("finish_auto_optimize");
      applyParams(res.params);
      setActivePreset("Auto Optimize");
      setNotice(`Optimized from your mic: noise floor ${res.noiseFloorDb.toFixed(1)} dB, speech ${res.speechRmsDb.toFixed(1)} dB, peak ${res.peakDb.toFixed(1)} dB → suppression ${NOISE_LEVELS[res.params.noiseLevel]}.`);
    } catch (e) { setNotice(String(e)); }
    finally { setBusy(""); }
  };

  const choosePreset = (name: string, p: Params) => {
    setActivePreset(name);
    localStorage.setItem("wahbxmic.preset", JSON.stringify(name));
    applyParams({ ...p, bypass: params.bypass });
  };

  const saveCustom = () => {
    const name = window.prompt("Name your preset:");
    if (!name) return;
    const next = { ...customPresets, [name]: params };
    setCustomPresets(next);
    localStorage.setItem("wahbxmic.customPresets", JSON.stringify(next));
    setActivePreset(name);
  };
  const deleteCustom = (name: string) => {
    const next = { ...customPresets };
    delete next[name];
    setCustomPresets(next);
    localStorage.setItem("wahbxmic.customPresets", JSON.stringify(next));
  };

  const voiceGlow = Math.max(0, Math.min(1, (levels.inputRmsDb + 55) / 45));

  return (
    <div className="app">
      {snow && <Snow />}
      <aside className="sidebar">
        <div className="brand">
          <div className="brand-mark">W</div>
          <div><div className="brand-name">WAHBxMic</div><div className="brand-sub">by WAHBx</div></div>
        </div>
        <nav>
          {PAGES.map((p) => (
            <button key={p.id} className={`nav-item ${page === p.id ? "active" : ""}`} onClick={() => setPage(p.id)}>
              <span className="nav-icon">{p.icon}</span>{p.label}
            </button>
          ))}
        </nav>
        <div className="sidebar-status">
          <span className={`dot ${status.running ? "live" : ""}`} />
          {status.running ? "Processing live" : "Processing off"}
          {status.running && <div className="muted small">{status.rnnoiseActive ? "RNNoise AI active" : "RNNoise off (needs 48 kHz)"}</div>}
        </div>
      </aside>

      <main className="content">
        {notice && <div className="notice" onClick={() => setNotice(null)}>{notice}</div>}
        {status.error && <div className="notice error">{status.error}</div>}

        {page === "dashboard" && (
          <>
            <header className="page-head">
              <div><h1>Dashboard</h1><p>{status.inputName ?? devices?.defaultInput ?? "No microphone detected"}</p></div>
              <div className="head-actions">
                <button className="btn ghost" onClick={autoOptimize} disabled={busy === "optimize"}>
                  {busy === "optimize" ? "Measuring…" : "✦ Auto Optimize"}
                </button>
                {status.running
                  ? <button className="btn danger" onClick={stop}>Stop processing</button>
                  : <button className="btn primary" onClick={start} disabled={busy === "start"}>Start processing</button>}
              </div>
            </header>

            <section className="card setup-card">
              <h3>🎙 WAHBxMic microphone setup</h3>
              <div className="checklist">
                <div className={`check-item ${devices?.virtualMicInstalled ? "done" : ""}`}>
                  <span className="check-mark">{devices?.virtualMicInstalled ? "✓" : "1"}</span>
                  <span>{devices?.virtualMicInstalled
                    ? <>Virtual microphone ready{devices.virtualMicNamed ? <> — named <b>WAHBxMic Virtual Microphone</b></> : ""}</>
                    : "Create the WAHBxMic microphone (one-time setup)"}</span>
                </div>
                <div className={`check-item ${status.running ? "done" : ""}`}>
                  <span className="check-mark">{status.running ? "✓" : "2"}</span>
                  <span>{status.running ? "Processing is running" : "Press Start processing"}</span>
                </div>
                <div className="check-item">
                  <span className="check-mark">3</span>
                  <span>In Discord / OBS choose microphone = <b>{devices?.discordMicName ?? "WAHBxMic Virtual Microphone"}</b></span>
                </div>
              </div>
              <div className="setup-actions">
                {!devices?.virtualMicNamed && (
                  <button className="btn primary" onClick={createVirtualMic} disabled={busy === "vmic"}>
                    {busy === "vmic" ? "Creating…" : devices?.virtualMicInstalled ? "Create WAHBxMic microphone" : "Create WAHBxMic microphone (install VB-CABLE)"}
                  </button>
                )}
                <button className="btn ghost" onClick={refreshDevices}>Recheck</button>
                {devices?.virtualMicNamed && (
                  <button className="btn ghost" onClick={restoreVirtualMic} disabled={busy === "vmic"}>Restore original name</button>
                )}
              </div>
              <p className="muted small">💡 Sounds muffled? Your laptop may already remove noise by itself — stacking two noise
                removers dulls the voice. Use the <b>Clean Laptop Mic</b> preset (now the default) and let Auto Optimize
                measure: on a clean mic it stays transparent instead of forcing Strong.</p>
              <p className="muted small">Honest note: the device is the free, signed VB-CABLE virtual cable renamed to WAHBxMic —
                Windows blocks unsigned custom drivers, so this is the safe way to get a real selectable microphone.</p>
              {status.running && status.outputMuted && (
                <p className="muted"><b>Output is muted on purpose</b> — no virtual microphone yet, so nothing is sent to your
                  speakers (that feedback was the weird sound). Finish step 1 and Discord will hear the processed voice.</p>
              )}
            </section>

            <section className="card hero">
              <div className="mic-orb" style={{ boxShadow: `0 0 ${30 + voiceGlow * 90}px rgba(168,85,247,${0.35 + voiceGlow * 0.5})` }}>
                <span className="mic-glyph">🎙</span>
                <span className="orb-ring" style={{ transform: `scale(${1 + voiceGlow * 0.35})`, opacity: 0.25 + voiceGlow * 0.6 }} />
              </div>
              <div className="hero-info">
                <div className="hero-title">{params.bypass ? "Bypassed — raw microphone" : activePreset}</div>
                <div className="muted">
                  {status.running
                    ? `${status.inputName} → ${status.outputName} · ${status.sampleRate} Hz`
                    : `Press Start, then select “${devices?.discordMicName ?? "WAHBxMic Virtual Microphone"}” as your mic in Discord / OBS.`}
                </div>
                <div className="chips">
                  <span className="chip">Noise: {params.noiseEnabled ? NOISE_LEVELS[params.noiseLevel] : "Off"}</span>
                  <span className="chip">{levels.voiceActive ? "Voice detected" : "No voice"}</span>
                  <span className="chip">Noise floor {levels.noiseFloorDb.toFixed(0)} dB</span>
                  {levels.clipping && <span className="chip warn">Clipping!</span>}
                </div>
                <Toggle label="Bypass processing (instant raw mic)" value={params.bypass}
                  onChange={(v) => applyParams({ ...params, bypass: v })} />
                <Toggle label="Hear myself (monitor — headphones only!)" value={monitor}
                  onChange={toggleMonitor} />
              </div>
            </section>

            <section className="grid2">
              <div className="card">
                <h3>Live levels</h3>
                <Meter label="Microphone input" db={levels.inputRmsDb} peakDb={levels.inputPeakDb} />
                <Meter label="Processed output" db={levels.outputRmsDb} peakDb={levels.outputPeakDb} />
              </div>
              <div className="card">
                <h3>Quick preset</h3>
                <div className="preset-mini">
                  {Object.keys(PRESETS).slice(0, 6).map((name) => (
                    <button key={name} className={`chip-btn ${activePreset === name ? "active" : ""}`}
                      onClick={() => choosePreset(name, PRESETS[name])}>{name}</button>
                  ))}
                </div>
                <button className="btn ghost small" onClick={() => setPage("test")}>Open Test Studio →</button>
              </div>
            </section>
          </>
        )}

        {page === "enhance" && (
          <>
            <header className="page-head"><div><h1>Microphone Enhancement</h1><p>Every control changes the real Rust DSP chain live.</p></div></header>
            <section className="grid2">
              <div className="card">
                <h3>AI noise suppression (RNNoise)</h3>
                <Toggle label="Enabled" value={params.noiseEnabled} onChange={(v) => patch({ noiseEnabled: v })} />
                <div className="segmented">
                  {NOISE_LEVELS.map((label, i) => (
                    <button key={label} className={params.noiseLevel === i ? "active" : ""}
                      onClick={() => patch({ noiseLevel: i })}>{label}</button>
                  ))}
                </div>
                <Toggle label="Noise gate" value={params.gateEnabled} onChange={(v) => patch({ gateEnabled: v })} />
                <Slider label="Gate threshold" value={params.gateThresholdDb} min={-70} max={-25} step={1} unit=" dB"
                  onChange={(v) => patch({ gateThresholdDb: v })} />
                <Toggle label="High-pass filter (rumble / plosives)" value={params.highpassEnabled}
                  onChange={(v) => patch({ highpassEnabled: v })} />
                <Slider label="High-pass frequency" value={params.highpassHz} min={40} max={200} step={5} unit=" Hz"
                  onChange={(v) => patch({ highpassHz: v })} />
              </div>

              <div className="card">
                <h3>Voice equalizer</h3>
                <Toggle label="Enabled" value={params.eqEnabled} onChange={(v) => patch({ eqEnabled: v })} />
                {EQ_LABELS.map((label, i) => (
                  <Slider key={label} label={label} value={params.eqGainsDb[i]} min={-12} max={12} step={0.5} unit=" dB"
                    onChange={(v) => {
                      const gains = [...params.eqGainsDb]; gains[i] = v; patch({ eqGainsDb: gains });
                    }} />
                ))}
              </div>

              <div className="card">
                <h3>Compressor</h3>
                <Toggle label="Enabled" value={params.compEnabled} onChange={(v) => patch({ compEnabled: v })} />
                <Slider label="Threshold" value={params.compThresholdDb} min={-40} max={0} step={1} unit=" dB" onChange={(v) => patch({ compThresholdDb: v })} />
                <Slider label="Ratio" value={params.compRatio} min={1} max={10} step={0.5} unit=":1" onChange={(v) => patch({ compRatio: v })} />
                <Slider label="Attack" value={params.compAttackMs} min={1} max={50} step={1} unit=" ms" onChange={(v) => patch({ compAttackMs: v })} />
                <Slider label="Release" value={params.compReleaseMs} min={40} max={400} step={10} unit=" ms" onChange={(v) => patch({ compReleaseMs: v })} />
                <Slider label="Makeup gain" value={params.compMakeupDb} min={0} max={12} step={0.5} unit=" dB" onChange={(v) => patch({ compMakeupDb: v })} />
              </div>

              <div className="card">
                <h3>De-esser & automatic gain</h3>
                <Toggle label="De-esser (harsh S sounds)" value={params.deesserEnabled} onChange={(v) => patch({ deesserEnabled: v })} />
                <Slider label="De-esser amount" value={Math.round(params.deesserAmount * 100)} min={0} max={100} step={5} unit="%"
                  onChange={(v) => patch({ deesserAmount: v / 100 })} />
                <Toggle label="Automatic gain control" value={params.agcEnabled} onChange={(v) => patch({ agcEnabled: v })} />
                <Slider label="AGC target level" value={params.agcTargetDb} min={-30} max={-6} step={1} unit=" dB" onChange={(v) => patch({ agcTargetDb: v })} />
                <Slider label="Output gain" value={params.outputGainDb} min={-12} max={12} step={0.5} unit=" dB" onChange={(v) => patch({ outputGainDb: v })} />
              </div>
            </section>
          </>
        )}

        {page === "presets" && (
          <>
            <header className="page-head">
              <div><h1>Presets</h1><p>Each preset is a real DSP configuration. Active: <b>{activePreset}</b></p></div>
              <button className="btn primary" onClick={saveCustom}>Save current as preset</button>
            </header>
            <section className="preset-grid">
              {Object.entries(PRESETS).map(([name, p]) => (
                <button key={name} className={`card preset-card ${activePreset === name ? "active" : ""}`}
                  onClick={() => choosePreset(name, p)}>
                  <div className="preset-name">{name}</div>
                  <div className="muted small">Noise {NOISE_LEVELS[p.noiseLevel]} · Comp {p.compRatio}:1 · EQ {p.eqGainsDb.map((g) => (g > 0 ? `+${g}` : g)).join(" / ")}</div>
                </button>
              ))}
              {Object.entries(customPresets).map(([name, p]) => (
                <div key={name} className={`card preset-card ${activePreset === name ? "active" : ""}`}>
                  <button className="preset-main" onClick={() => choosePreset(name, p)}>
                    <div className="preset-name">{name} <span className="muted small">(custom)</span></div>
                    <div className="muted small">Noise {NOISE_LEVELS[p.noiseLevel]} · Comp {p.compRatio}:1</div>
                  </button>
                  <button className="btn ghost small" onClick={() => deleteCustom(name)}>Delete</button>
                </div>
              ))}
            </section>
          </>
        )}

        {page === "test" && (
          <>
            <header className="page-head"><div><h1>Microphone Test Studio</h1><p>Live data from the audio engine — nothing simulated.</p></div></header>
            <section className="card">
              <h3>Input waveform (level history)</h3>
              <div className="wave">
                {history.map((db, i) => (
                  <span key={i} style={{ height: `${Math.max(3, ((db + 60) / 60) * 100)}%` }} />
                ))}
              </div>
              <Meter label="Input" db={levels.inputRmsDb} peakDb={levels.inputPeakDb} />
              <Meter label="Processed output" db={levels.outputRmsDb} peakDb={levels.outputPeakDb} />
              <div className="chips">
                <span className="chip">Noise floor {levels.noiseFloorDb.toFixed(1)} dB</span>
                <span className="chip">Peak {levels.inputPeakDb.toFixed(1)} dB</span>
                <span className={`chip ${levels.clipping ? "warn" : ""}`}>{levels.clipping ? "Clipping — move back / lower mic gain" : "No clipping"}</span>
                <span className="chip">{levels.rnnoiseActive ? "RNNoise AI active" : "RNNoise inactive"}</span>
              </div>
            </section>
            <section className="card">
              <h3>Before / after</h3>
              <p className="muted">Put headphones on, turn on Hear myself, press Start, then flip Bypass to A/B raw vs
                processed instantly. Or in Discord/OBS select <b>{devices?.discordMicName ?? "WAHBxMic Virtual Microphone"}</b> and
                use their mic test to hear exactly what others hear.</p>
              <Toggle label="Hear myself (monitor — headphones only!)" value={monitor} onChange={toggleMonitor} />
              <Toggle label="Bypass (raw microphone)" value={params.bypass}
                onChange={(v) => applyParams({ ...params, bypass: v })} />
            </section>
          </>
        )}

        {page === "devices" && (
          <>
            <header className="page-head">
              <div><h1>Devices</h1><p>Processed audio goes to the WAHBxMic virtual microphone; apps choose it as their mic.</p></div>
              <button className="btn ghost" onClick={refreshDevices}>Refresh</button>
            </header>
            <section className="grid2">
              <div className="card">
                <h3>Microphone (input)</h3>
                {(devices?.inputs ?? []).map((name) => (
                  <button key={name} className={`device-row ${inputName === name ? "active" : ""}`}
                    onClick={() => { setInputName(name); localStorage.setItem("wahbxmic.input", JSON.stringify(name)); }}>
                    🎙 {name}{name === devices?.defaultInput ? " · default" : ""}
                  </button>
                ))}
                {devices && devices.inputs.length === 0 && <p className="muted">No microphones found. Check Windows privacy settings → Microphone.</p>}
              </div>
              <div className="card">
                <h3>Monitor device (Hear myself — headphones)</h3>
                {(devices?.outputs ?? []).map((name) => (
                  <button key={name} className={`device-row ${outputName === name ? "active" : ""}`}
                    onClick={() => { setOutputName(name); localStorage.setItem("wahbxmic.output", JSON.stringify(name)); }}>
                    🔊 {name}{name === devices?.vbCableInput ? " · virtual mic (automatic)" : ""}
                  </button>
                ))}
              </div>
            </section>
            <section className="card">
              <h3>WAHBxMic virtual microphone</h3>
              {devices?.virtualMicInstalled ? (
                <p className="muted">✓ Virtual microphone detected. Press Start, then in Discord / OBS / Zoom choose
                  microphone = <b>{devices.discordMicName}</b>. Processed audio is routed there automatically —
                  it is never sent to your speakers unless you enable Hear myself.</p>
              ) : (
                <p className="muted">Not installed yet. Click Create below: it opens the official VB-CABLE page
                  (free, signed). Install as administrator, restart Windows, press Recheck, then click
                  Create again to name it <b>WAHBxMic Virtual Microphone</b> in Discord.</p>
              )}
              <div className="setup-actions">
                {!devices?.virtualMicNamed && (
                  <button className="btn primary" onClick={createVirtualMic} disabled={busy === "vmic"}>
                    {busy === "vmic" ? "Creating…" : "Create WAHBxMic microphone"}
                  </button>
                )}
                <button className="btn ghost" onClick={refreshDevices}>Recheck</button>
                {devices?.virtualMicNamed && (
                  <button className="btn ghost" onClick={restoreVirtualMic} disabled={busy === "vmic"}>Restore original name</button>
                )}
              </div>
              <p className="muted small">Tip: set your mic format to 48000 Hz in Windows Sound settings so RNNoise AI suppression can run.
                Renaming asks for administrator permission and briefly restarts Windows audio; original names are saved for undo.</p>
            </section>
          </>
        )}

        {page === "settings" && (
          <>
            <header className="page-head"><div><h1>Settings</h1><p>Saved locally on this PC. No accounts, no telemetry, audio never leaves your machine.</p></div></header>
            <section className="card">
              <Toggle label="Snow animation" value={snow} onChange={(v) => { setSnow(v); localStorage.setItem("wahbxmic.snow", JSON.stringify(v)); }} />
              <Toggle label="Start processing automatically on launch" value={autoStart}
                onChange={(v) => { setAutoStart(v); localStorage.setItem("wahbxmic.autoStart", JSON.stringify(v)); }} />
              <div className="settings-actions">
                <button className="btn ghost" onClick={() => { applyParams(DEFAULT_PARAMS); setActivePreset("Custom"); }}>Reset audio settings</button>
                <button className="btn ghost" onClick={() => setNotice("You are on WAHBxMic v1.2.0. New versions are published on GitHub Releases.")}>Check for updates</button>
              </div>
            </section>
            <section className="card">
              <h3>About WAHBxMic</h3>
              <p className="muted">Version 1.2.0 · by WAHBx. Rust + Tauri 2, RNNoise AI noise suppression (pure-Rust
                nnnoiseless), 5-band EQ, compressor, de-esser, AGC and limiter — all processed locally in real time.</p>
            </section>
          </>
        )}
      </main>
    </div>
  );
}
