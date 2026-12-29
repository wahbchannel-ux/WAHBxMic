import { jsx as _jsx, jsxs as _jsxs, Fragment as _Fragment } from "react/jsx-runtime";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
const DEFAULT_PARAMS = {
    bypass: false, noiseLevel: 1, noiseEnabled: true,
    gateEnabled: true, gateThresholdDb: -50,
    highpassEnabled: true, highpassHz: 80,
    eqEnabled: true, eqGainsDb: [0, -1, 0, 2, 2.5],
    compEnabled: true, compThresholdDb: -18, compRatio: 3,
    compAttackMs: 5, compReleaseMs: 120, compMakeupDb: 3,
    deesserEnabled: true, deesserAmount: 0.4,
    agcEnabled: true, agcTargetDb: -16, outputGainDb: 0,
};
const NOISE_LEVELS = ["Natural", "Balanced", "Strong", "Maximum"];
const EQ_LABELS = ["100 Hz", "300 Hz", "1 kHz", "3 kHz", "8 kHz"];
/* ---------- presets: real DSP parameter sets, not just names ---------- */
function preset(patch) {
    return { ...DEFAULT_PARAMS, ...patch, eqGainsDb: patch.eqGainsDb ?? [...DEFAULT_PARAMS.eqGainsDb] };
}
const PRESETS = {
    "Professional Studio": preset({ noiseLevel: 1, eqGainsDb: [-1, -2, 0, 2.5, 3], compThresholdDb: -16, compRatio: 2.5, compMakeupDb: 2, deesserAmount: 0.5, highpassHz: 70 }),
    "Podcast Voice": preset({ noiseLevel: 2, eqGainsDb: [2, 0, 0, 2, 2], compThresholdDb: -20, compRatio: 4, compMakeupDb: 5, agcTargetDb: -14, highpassHz: 75 }),
    "Streaming Voice": preset({ noiseLevel: 2, eqGainsDb: [1, -1, 1, 3, 3.5], compThresholdDb: -18, compRatio: 3.5, compMakeupDb: 4, gateThresholdDb: -48 }),
    "Gaming Voice": preset({ noiseLevel: 3, eqGainsDb: [-3, -2, 1.5, 4, 4], compThresholdDb: -16, compRatio: 4, compMakeupDb: 4, gateThresholdDb: -44, highpassHz: 100 }),
    "Discord Voice": preset({ noiseLevel: 2, eqGainsDb: [-2, -1, 1, 3, 3], compThresholdDb: -18, compRatio: 3, compMakeupDb: 3.5, gateThresholdDb: -46 }),
    "Meeting Voice": preset({ noiseLevel: 1, eqGainsDb: [-2, 0, 1.5, 2.5, 2], compThresholdDb: -20, compRatio: 2.5, compMakeupDb: 4, deesserAmount: 0.3 }),
    "Natural Voice": preset({ noiseLevel: 0, eqGainsDb: [0, 0, 0, 0.5, 1], compThresholdDb: -14, compRatio: 2, compMakeupDb: 1, agcEnabled: false, deesserAmount: 0.25 }),
    "Deep Voice": preset({ noiseLevel: 1, eqGainsDb: [5, 3, 0, 1, 1.5], compThresholdDb: -18, compRatio: 3, compMakeupDb: 3, highpassHz: 60 }),
    "Clear Voice": preset({ noiseLevel: 2, eqGainsDb: [-3, -2, 1, 4, 5], compThresholdDb: -18, compRatio: 3, compMakeupDb: 3, deesserAmount: 0.6, highpassHz: 90 }),
    "Laptop Mic Boost": preset({ noiseLevel: 3, eqGainsDb: [-4, -3, 2, 4.5, 5], compThresholdDb: -24, compRatio: 4, compMakeupDb: 7, gateThresholdDb: -45, highpassHz: 110, agcTargetDb: -13 }),
};
const PAGES = [
    { id: "dashboard", label: "Dashboard", icon: "◉" },
    { id: "enhance", label: "Enhancement", icon: "✦" },
    { id: "presets", label: "Presets", icon: "▦" },
    { id: "test", label: "Test Studio", icon: "∿" },
    { id: "devices", label: "Devices", icon: "🎙" },
    { id: "settings", label: "Settings", icon: "⚙" },
];
function load(key, fallback) {
    try {
        const raw = localStorage.getItem(key);
        return raw ? JSON.parse(raw) : fallback;
    }
    catch {
        return fallback;
    }
}
/* ---------- small components ---------- */
function Snow() {
    const flakes = useMemo(() => Array.from({ length: 70 }, (_, i) => ({
        left: (i * 37.7) % 100,
        size: 1.5 + ((i * 13) % 4),
        duration: 11 + ((i * 7) % 14),
        delay: -((i * 3.1) % 18),
        opacity: 0.15 + ((i * 11) % 40) / 100,
        drift: ((i * 17) % 60) - 30,
    })), []);
    return (_jsx("div", { className: "snow", "aria-hidden": true, children: flakes.map((f, i) => (_jsx("span", { style: {
                left: `${f.left}%`, width: f.size, height: f.size, opacity: f.opacity,
                animationDuration: `${f.duration}s`, animationDelay: `${f.delay}s`,
                ["--drift"]: `${f.drift}px`,
            } }, i))) }));
}
function Meter({ label, db, peakDb }) {
    const pct = Math.max(0, Math.min(100, ((db + 60) / 60) * 100));
    const peakPct = Math.max(0, Math.min(100, ((peakDb + 60) / 60) * 100));
    return (_jsxs("div", { className: "meter", children: [_jsxs("div", { className: "meter-head", children: [_jsx("span", { children: label }), _jsxs("span", { className: "mono", children: [db <= -59 ? "−∞" : db.toFixed(1), " dB"] })] }), _jsxs("div", { className: "meter-track", children: [_jsx("div", { className: "meter-fill", style: { width: `${pct}%` } }), _jsx("div", { className: "meter-peak", style: { left: `${peakPct}%` } })] })] }));
}
function Toggle({ label, value, onChange }) {
    return (_jsxs("label", { className: "toggle-row", children: [_jsx("span", { children: label }), _jsx("button", { type: "button", className: `switch ${value ? "on" : ""}`, onClick: () => onChange(!value), "aria-pressed": value, children: _jsx("span", { className: "knob" }) })] }));
}
function Slider({ label, value, min, max, step, unit, onChange }) {
    return (_jsxs("div", { className: "slider-row", children: [_jsxs("div", { className: "slider-head", children: [_jsx("span", { children: label }), _jsxs("span", { className: "mono", children: [value, unit] })] }), _jsx("input", { type: "range", min: min, max: max, step: step, value: value, onChange: (e) => onChange(parseFloat(e.target.value)) })] }));
}
/* ---------- app ---------- */
export default function App() {
    const [page, setPage] = useState("dashboard");
    const [params, setParamsState] = useState(() => load("wahbxmic.params", DEFAULT_PARAMS));
    const [activePreset, setActivePreset] = useState(() => load("wahbxmic.preset", "Discord Voice"));
    const [customPresets, setCustomPresets] = useState(() => load("wahbxmic.customPresets", {}));
    const [devices, setDevices] = useState(null);
    const [inputName, setInputName] = useState(() => load("wahbxmic.input", ""));
    const [outputName, setOutputName] = useState(() => load("wahbxmic.output", ""));
    const [status, setStatus] = useState({
        running: false, inputName: null, outputName: null, sampleRate: 0,
        rnnoiseActive: false, warning: null, error: null,
    });
    const [levels, setLevels] = useState({
        inputRmsDb: -60, inputPeakDb: -60, outputRmsDb: -60, outputPeakDb: -60,
        noiseFloorDb: -60, clipping: false, rnnoiseActive: false, voiceActive: false,
    });
    const [snow, setSnow] = useState(() => load("wahbxmic.snow", true));
    const [autoStart, setAutoStart] = useState(() => load("wahbxmic.autoStart", false));
    const [busy, setBusy] = useState("");
    const [notice, setNotice] = useState(null);
    const [history, setHistory] = useState(Array(72).fill(-60));
    const startedRef = useRef(false);
    const applyParams = useCallback((p) => {
        setParamsState(p);
        localStorage.setItem("wahbxmic.params", JSON.stringify(p));
        invoke("set_params", { params: p }).catch(() => { });
    }, []);
    const patch = useCallback((partial) => {
        setActivePreset("Custom");
        applyParams({ ...params, ...partial });
    }, [params, applyParams]);
    const refreshDevices = useCallback(async () => {
        try {
            const list = await invoke("list_devices");
            setDevices(list);
            if (!inputName && list.defaultInput)
                setInputName(list.defaultInput);
            if (!outputName)
                setOutputName(list.vbCableInput ?? list.defaultOutput ?? "");
        }
        catch (e) {
            setNotice(`Could not list devices: ${e}`);
        }
    }, [inputName, outputName]);
    const start = useCallback(async () => {
        setBusy("start");
        try {
            await invoke("set_params", { params });
            const st = await invoke("start_processing", {
                inputName: inputName || null, outputName: outputName || null,
            });
            setStatus(st);
            setNotice(st.warning);
        }
        catch (e) {
            setStatus((s) => ({ ...s, running: false, error: String(e) }));
        }
        finally {
            setBusy("");
        }
    }, [params, inputName, outputName]);
    const stop = useCallback(async () => {
        const st = await invoke("stop_processing").catch(() => null);
        if (st)
            setStatus(st);
    }, []);
    useEffect(() => { refreshDevices(); }, []); // eslint-disable-line react-hooks/exhaustive-deps
    useEffect(() => {
        invoke("set_params", { params }).catch(() => { });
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
                const lv = await invoke("get_levels");
                setLevels(lv);
                setHistory((h) => [...h.slice(1), lv.inputRmsDb]);
                if (status.running) {
                    const st = await invoke("get_status");
                    if (st.error)
                        setStatus(st);
                }
            }
            catch { /* engine not ready yet */ }
        }, 90);
        return () => clearInterval(id);
    }, [status.running]);
    const autoOptimize = async () => {
        if (!status.running) {
            setNotice("Press Start processing first, then Auto Optimize measures your real mic.");
            return;
        }
        setBusy("optimize");
        setNotice("Measuring… stay silent 1 second, then speak normally.");
        try {
            await invoke("start_auto_optimize");
            await new Promise((r) => setTimeout(r, 2600));
            const res = await invoke("finish_auto_optimize");
            applyParams(res.params);
            setActivePreset("Auto Optimize");
            setNotice(`Optimized from your mic: noise floor ${res.noiseFloorDb.toFixed(1)} dB, speech ${res.speechRmsDb.toFixed(1)} dB, peak ${res.peakDb.toFixed(1)} dB → suppression ${NOISE_LEVELS[res.params.noiseLevel]}.`);
        }
        catch (e) {
            setNotice(String(e));
        }
        finally {
            setBusy("");
        }
    };
    const choosePreset = (name, p) => {
        setActivePreset(name);
        localStorage.setItem("wahbxmic.preset", JSON.stringify(name));
        applyParams({ ...p, bypass: params.bypass });
    };
    const saveCustom = () => {
        const name = window.prompt("Name your preset:");
        if (!name)
            return;
        const next = { ...customPresets, [name]: params };
        setCustomPresets(next);
        localStorage.setItem("wahbxmic.customPresets", JSON.stringify(next));
        setActivePreset(name);
    };
    const deleteCustom = (name) => {
        const next = { ...customPresets };
        delete next[name];
        setCustomPresets(next);
        localStorage.setItem("wahbxmic.customPresets", JSON.stringify(next));
    };
    const voiceGlow = Math.max(0, Math.min(1, (levels.inputRmsDb + 55) / 45));
    return (_jsxs("div", { className: "app", children: [snow && _jsx(Snow, {}), _jsxs("aside", { className: "sidebar", children: [_jsxs("div", { className: "brand", children: [_jsx("div", { className: "brand-mark", children: "W" }), _jsxs("div", { children: [_jsx("div", { className: "brand-name", children: "WAHBxMic" }), _jsx("div", { className: "brand-sub", children: "by WAHBx" })] })] }), _jsx("nav", { children: PAGES.map((p) => (_jsxs("button", { className: `nav-item ${page === p.id ? "active" : ""}`, onClick: () => setPage(p.id), children: [_jsx("span", { className: "nav-icon", children: p.icon }), p.label] }, p.id))) }), _jsxs("div", { className: "sidebar-status", children: [_jsx("span", { className: `dot ${status.running ? "live" : ""}` }), status.running ? "Processing live" : "Processing off", status.running && _jsx("div", { className: "muted small", children: status.rnnoiseActive ? "RNNoise AI active" : "RNNoise off (needs 48 kHz)" })] })] }), _jsxs("main", { className: "content", children: [notice && _jsx("div", { className: "notice", onClick: () => setNotice(null), children: notice }), status.error && _jsx("div", { className: "notice error", children: status.error }), page === "dashboard" && (_jsxs(_Fragment, { children: [_jsxs("header", { className: "page-head", children: [_jsxs("div", { children: [_jsx("h1", { children: "Dashboard" }), _jsx("p", { children: status.inputName ?? devices?.defaultInput ?? "No microphone detected" })] }), _jsxs("div", { className: "head-actions", children: [_jsx("button", { className: "btn ghost", onClick: autoOptimize, disabled: busy === "optimize", children: busy === "optimize" ? "Measuring…" : "✦ Auto Optimize" }), status.running
                                                ? _jsx("button", { className: "btn danger", onClick: stop, children: "Stop processing" })
                                                : _jsx("button", { className: "btn primary", onClick: start, disabled: busy === "start", children: "Start processing" })] })] }), _jsxs("section", { className: "card hero", children: [_jsxs("div", { className: "mic-orb", style: { boxShadow: `0 0 ${30 + voiceGlow * 90}px rgba(168,85,247,${0.35 + voiceGlow * 0.5})` }, children: [_jsx("span", { className: "mic-glyph", children: "\uD83C\uDF99" }), _jsx("span", { className: "orb-ring", style: { transform: `scale(${1 + voiceGlow * 0.35})`, opacity: 0.25 + voiceGlow * 0.6 } })] }), _jsxs("div", { className: "hero-info", children: [_jsx("div", { className: "hero-title", children: params.bypass ? "Bypassed — raw microphone" : activePreset }), _jsx("div", { className: "muted", children: status.running
                                                    ? `${status.inputName} → ${status.outputName} · ${status.sampleRate} Hz`
                                                    : "Press Start, then select “CABLE Output” as your mic in Discord / OBS." }), _jsxs("div", { className: "chips", children: [_jsxs("span", { className: "chip", children: ["Noise: ", params.noiseEnabled ? NOISE_LEVELS[params.noiseLevel] : "Off"] }), _jsx("span", { className: "chip", children: levels.voiceActive ? "Voice detected" : "No voice" }), _jsxs("span", { className: "chip", children: ["Noise floor ", levels.noiseFloorDb.toFixed(0), " dB"] }), levels.clipping && _jsx("span", { className: "chip warn", children: "Clipping!" })] }), _jsx(Toggle, { label: "Bypass processing (instant raw mic)", value: params.bypass, onChange: (v) => applyParams({ ...params, bypass: v }) })] })] }), _jsxs("section", { className: "grid2", children: [_jsxs("div", { className: "card", children: [_jsx("h3", { children: "Live levels" }), _jsx(Meter, { label: "Microphone input", db: levels.inputRmsDb, peakDb: levels.inputPeakDb }), _jsx(Meter, { label: "Processed output", db: levels.outputRmsDb, peakDb: levels.outputPeakDb })] }), _jsxs("div", { className: "card", children: [_jsx("h3", { children: "Quick preset" }), _jsx("div", { className: "preset-mini", children: Object.keys(PRESETS).slice(0, 6).map((name) => (_jsx("button", { className: `chip-btn ${activePreset === name ? "active" : ""}`, onClick: () => choosePreset(name, PRESETS[name]), children: name }, name))) }), _jsx("button", { className: "btn ghost small", onClick: () => setPage("test"), children: "Open Test Studio \u2192" })] })] })] })), page === "enhance" && (_jsxs(_Fragment, { children: [_jsx("header", { className: "page-head", children: _jsxs("div", { children: [_jsx("h1", { children: "Microphone Enhancement" }), _jsx("p", { children: "Every control changes the real Rust DSP chain live." })] }) }), _jsxs("section", { className: "grid2", children: [_jsxs("div", { className: "card", children: [_jsx("h3", { children: "AI noise suppression (RNNoise)" }), _jsx(Toggle, { label: "Enabled", value: params.noiseEnabled, onChange: (v) => patch({ noiseEnabled: v }) }), _jsx("div", { className: "segmented", children: NOISE_LEVELS.map((label, i) => (_jsx("button", { className: params.noiseLevel === i ? "active" : "", onClick: () => patch({ noiseLevel: i }), children: label }, label))) }), _jsx(Toggle, { label: "Noise gate", value: params.gateEnabled, onChange: (v) => patch({ gateEnabled: v }) }), _jsx(Slider, { label: "Gate threshold", value: params.gateThresholdDb, min: -70, max: -25, step: 1, unit: " dB", onChange: (v) => patch({ gateThresholdDb: v }) }), _jsx(Toggle, { label: "High-pass filter (rumble / plosives)", value: params.highpassEnabled, onChange: (v) => patch({ highpassEnabled: v }) }), _jsx(Slider, { label: "High-pass frequency", value: params.highpassHz, min: 40, max: 200, step: 5, unit: " Hz", onChange: (v) => patch({ highpassHz: v }) })] }), _jsxs("div", { className: "card", children: [_jsx("h3", { children: "Voice equalizer" }), _jsx(Toggle, { label: "Enabled", value: params.eqEnabled, onChange: (v) => patch({ eqEnabled: v }) }), EQ_LABELS.map((label, i) => (_jsx(Slider, { label: label, value: params.eqGainsDb[i], min: -12, max: 12, step: 0.5, unit: " dB", onChange: (v) => {
                                                    const gains = [...params.eqGainsDb];
                                                    gains[i] = v;
                                                    patch({ eqGainsDb: gains });
                                                } }, label)))] }), _jsxs("div", { className: "card", children: [_jsx("h3", { children: "Compressor" }), _jsx(Toggle, { label: "Enabled", value: params.compEnabled, onChange: (v) => patch({ compEnabled: v }) }), _jsx(Slider, { label: "Threshold", value: params.compThresholdDb, min: -40, max: 0, step: 1, unit: " dB", onChange: (v) => patch({ compThresholdDb: v }) }), _jsx(Slider, { label: "Ratio", value: params.compRatio, min: 1, max: 10, step: 0.5, unit: ":1", onChange: (v) => patch({ compRatio: v }) }), _jsx(Slider, { label: "Attack", value: params.compAttackMs, min: 1, max: 50, step: 1, unit: " ms", onChange: (v) => patch({ compAttackMs: v }) }), _jsx(Slider, { label: "Release", value: params.compReleaseMs, min: 40, max: 400, step: 10, unit: " ms", onChange: (v) => patch({ compReleaseMs: v }) }), _jsx(Slider, { label: "Makeup gain", value: params.compMakeupDb, min: 0, max: 12, step: 0.5, unit: " dB", onChange: (v) => patch({ compMakeupDb: v }) })] }), _jsxs("div", { className: "card", children: [_jsx("h3", { children: "De-esser & automatic gain" }), _jsx(Toggle, { label: "De-esser (harsh S sounds)", value: params.deesserEnabled, onChange: (v) => patch({ deesserEnabled: v }) }), _jsx(Slider, { label: "De-esser amount", value: Math.round(params.deesserAmount * 100), min: 0, max: 100, step: 5, unit: "%", onChange: (v) => patch({ deesserAmount: v / 100 }) }), _jsx(Toggle, { label: "Automatic gain control", value: params.agcEnabled, onChange: (v) => patch({ agcEnabled: v }) }), _jsx(Slider, { label: "AGC target level", value: params.agcTargetDb, min: -30, max: -6, step: 1, unit: " dB", onChange: (v) => patch({ agcTargetDb: v }) }), _jsx(Slider, { label: "Output gain", value: params.outputGainDb, min: -12, max: 12, step: 0.5, unit: " dB", onChange: (v) => patch({ outputGainDb: v }) })] })] })] })), page === "presets" && (_jsxs(_Fragment, { children: [_jsxs("header", { className: "page-head", children: [_jsxs("div", { children: [_jsx("h1", { children: "Presets" }), _jsxs("p", { children: ["Each preset is a real DSP configuration. Active: ", _jsx("b", { children: activePreset })] })] }), _jsx("button", { className: "btn primary", onClick: saveCustom, children: "Save current as preset" })] }), _jsxs("section", { className: "preset-grid", children: [Object.entries(PRESETS).map(([name, p]) => (_jsxs("button", { className: `card preset-card ${activePreset === name ? "active" : ""}`, onClick: () => choosePreset(name, p), children: [_jsx("div", { className: "preset-name", children: name }), _jsxs("div", { className: "muted small", children: ["Noise ", NOISE_LEVELS[p.noiseLevel], " \u00B7 Comp ", p.compRatio, ":1 \u00B7 EQ ", p.eqGainsDb.map((g) => (g > 0 ? `+${g}` : g)).join(" / ")] })] }, name))), Object.entries(customPresets).map(([name, p]) => (_jsxs("div", { className: `card preset-card ${activePreset === name ? "active" : ""}`, children: [_jsxs("button", { className: "preset-main", onClick: () => choosePreset(name, p), children: [_jsxs("div", { className: "preset-name", children: [name, " ", _jsx("span", { className: "muted small", children: "(custom)" })] }), _jsxs("div", { className: "muted small", children: ["Noise ", NOISE_LEVELS[p.noiseLevel], " \u00B7 Comp ", p.compRatio, ":1"] })] }), _jsx("button", { className: "btn ghost small", onClick: () => deleteCustom(name), children: "Delete" })] }, name)))] })] })), page === "test" && (_jsxs(_Fragment, { children: [_jsx("header", { className: "page-head", children: _jsxs("div", { children: [_jsx("h1", { children: "Microphone Test Studio" }), _jsx("p", { children: "Live data from the audio engine \u2014 nothing simulated." })] }) }), _jsxs("section", { className: "card", children: [_jsx("h3", { children: "Input waveform (level history)" }), _jsx("div", { className: "wave", children: history.map((db, i) => (_jsx("span", { style: { height: `${Math.max(3, ((db + 60) / 60) * 100)}%` } }, i))) }), _jsx(Meter, { label: "Input", db: levels.inputRmsDb, peakDb: levels.inputPeakDb }), _jsx(Meter, { label: "Processed output", db: levels.outputRmsDb, peakDb: levels.outputPeakDb }), _jsxs("div", { className: "chips", children: [_jsxs("span", { className: "chip", children: ["Noise floor ", levels.noiseFloorDb.toFixed(1), " dB"] }), _jsxs("span", { className: "chip", children: ["Peak ", levels.inputPeakDb.toFixed(1), " dB"] }), _jsx("span", { className: `chip ${levels.clipping ? "warn" : ""}`, children: levels.clipping ? "Clipping — move back / lower mic gain" : "No clipping" }), _jsx("span", { className: "chip", children: levels.rnnoiseActive ? "RNNoise AI active" : "RNNoise inactive" })] })] }), _jsxs("section", { className: "card", children: [_jsx("h3", { children: "Before / after" }), _jsxs("p", { className: "muted", children: ["Speak, then flip Bypass on the Dashboard to hear the raw mic instantly, and flip it back for the processed voice. In Discord/OBS select ", _jsx("b", { children: "CABLE Output" }), " and use their mic test to hear exactly what others hear."] }), _jsx(Toggle, { label: "Bypass (raw microphone)", value: params.bypass, onChange: (v) => applyParams({ ...params, bypass: v }) })] })] })), page === "devices" && (_jsxs(_Fragment, { children: [_jsxs("header", { className: "page-head", children: [_jsxs("div", { children: [_jsx("h1", { children: "Devices" }), _jsx("p", { children: "Processed audio goes to the output; apps listen to CABLE Output." })] }), _jsx("button", { className: "btn ghost", onClick: refreshDevices, children: "Refresh" })] }), _jsxs("section", { className: "grid2", children: [_jsxs("div", { className: "card", children: [_jsx("h3", { children: "Microphone (input)" }), (devices?.inputs ?? []).map((name) => (_jsxs("button", { className: `device-row ${inputName === name ? "active" : ""}`, onClick: () => { setInputName(name); localStorage.setItem("wahbxmic.input", JSON.stringify(name)); }, children: ["\uD83C\uDF99 ", name, name === devices?.defaultInput ? " · default" : ""] }, name))), devices && devices.inputs.length === 0 && _jsx("p", { className: "muted", children: "No microphones found. Check Windows privacy settings \u2192 Microphone." })] }), _jsxs("div", { className: "card", children: [_jsx("h3", { children: "Output (send processed voice to)" }), (devices?.outputs ?? []).map((name) => (_jsxs("button", { className: `device-row ${outputName === name ? "active" : ""}`, onClick: () => { setOutputName(name); localStorage.setItem("wahbxmic.output", JSON.stringify(name)); }, children: ["\uD83D\uDD0A ", name, name === devices?.vbCableInput ? " · virtual mic ✓" : ""] }, name)))] })] }), _jsxs("section", { className: "card", children: [_jsx("h3", { children: "Virtual microphone (VB-CABLE)" }), devices?.vbCableInput ? (_jsxs("p", { className: "muted", children: ["\u2713 VB-CABLE detected. Keep output = ", _jsx("b", { children: devices.vbCableInput }), ", press Start, then in Discord / OBS / Zoom choose microphone = ", _jsx("b", { children: devices.vbCableOutput ?? "CABLE Output" }), "."] })) : (_jsxs("p", { className: "muted", children: ["VB-CABLE is not installed yet. It is the free, signed virtual audio cable WAHBxMic uses instead of an unsigned custom driver: download it from ", _jsx("b", { children: "vb-audio.com" }), ", install, restart Windows, then press Refresh here. Until then processed audio only plays to the output you select above."] })), _jsx("p", { className: "muted small", children: "Tip: set your mic format to 48000 Hz in Windows Sound settings so RNNoise AI suppression can run." })] })] })), page === "settings" && (_jsxs(_Fragment, { children: [_jsx("header", { className: "page-head", children: _jsxs("div", { children: [_jsx("h1", { children: "Settings" }), _jsx("p", { children: "Saved locally on this PC. No accounts, no telemetry, audio never leaves your machine." })] }) }), _jsxs("section", { className: "card", children: [_jsx(Toggle, { label: "Snow animation", value: snow, onChange: (v) => { setSnow(v); localStorage.setItem("wahbxmic.snow", JSON.stringify(v)); } }), _jsx(Toggle, { label: "Start processing automatically on launch", value: autoStart, onChange: (v) => { setAutoStart(v); localStorage.setItem("wahbxmic.autoStart", JSON.stringify(v)); } }), _jsxs("div", { className: "settings-actions", children: [_jsx("button", { className: "btn ghost", onClick: () => { applyParams(DEFAULT_PARAMS); setActivePreset("Custom"); }, children: "Reset audio settings" }), _jsx("button", { className: "btn ghost", onClick: () => setNotice("You are on WAHBxMic v1.0.0. New versions are published on GitHub Releases."), children: "Check for updates" })] })] }), _jsxs("section", { className: "card", children: [_jsx("h3", { children: "About WAHBxMic" }), _jsx("p", { className: "muted", children: "Version 1.0.0 \u00B7 by WAHBx. Rust + Tauri 2, RNNoise AI noise suppression (pure-Rust nnnoiseless), 5-band EQ, compressor, de-esser, AGC and limiter \u2014 all processed locally in real time." })] })] }))] })] }));
}
