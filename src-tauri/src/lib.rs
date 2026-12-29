mod audio;
mod virtual_mic;

use audio::{DeviceList, Engine, EngineStatus};
use serde::Serialize;
use tauri::State;
use wahbxmic_dsp::{Levels, Params};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AutoOptimizeResult {
    params: Params,
    noise_floor_db: f32,
    peak_db: f32,
    speech_rms_db: f32,
}

#[tauri::command]
fn list_devices() -> DeviceList {
    audio::list_devices()
}

#[tauri::command]
fn start_processing(
    engine: State<'_, Engine>,
    input_name: Option<String>,
    output_name: Option<String>,
    monitor_enabled: Option<bool>,
) -> Result<EngineStatus, String> {
    // output_name is now the optional monitor (headphones) device;
    // processed audio itself always routes to the virtual microphone.
    engine.start(input_name, output_name, monitor_enabled.unwrap_or(false))
}

#[tauri::command]
fn open_vb_cable_download() -> Result<virtual_mic::VirtualMicResult, String> {
    virtual_mic::open_download()
}

#[tauri::command]
fn rename_virtual_mic() -> Result<virtual_mic::VirtualMicResult, String> {
    virtual_mic::rename()
}

#[tauri::command]
fn restore_virtual_mic_name() -> Result<virtual_mic::VirtualMicResult, String> {
    virtual_mic::restore()
}

#[tauri::command]
fn stop_processing(engine: State<'_, Engine>) -> EngineStatus {
    engine.stop();
    engine.status.lock().unwrap().clone()
}

#[tauri::command]
fn set_params(engine: State<'_, Engine>, params: Params) {
    engine.set_params(params);
}

#[tauri::command]
fn get_params(engine: State<'_, Engine>) -> Params {
    engine.params.lock().unwrap().clone()
}

#[tauri::command]
fn get_levels(engine: State<'_, Engine>) -> Levels {
    *engine.levels.lock().unwrap()
}

#[tauri::command]
fn get_status(engine: State<'_, Engine>) -> EngineStatus {
    engine.status.lock().unwrap().clone()
}

/// Auto Optimize step 1: begin measuring the live mic. The UI waits ~2.5 s
/// (1 s silence + speaking) then calls `finish_auto_optimize`.
#[tauri::command]
fn start_auto_optimize(engine: State<'_, Engine>) {
    engine.start_measure();
}

#[tauri::command]
fn finish_auto_optimize(engine: State<'_, Engine>) -> Result<AutoOptimizeResult, String> {
    let (noise_floor_db, peak_db, speech_rms_db) = engine.finish_measure()?;
    let params = wahbxmic_dsp::recommend(noise_floor_db, peak_db, speech_rms_db);
    engine.set_params(params.clone());
    Ok(AutoOptimizeResult {
        params,
        noise_floor_db,
        peak_db,
        speech_rms_db,
    })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(Engine::new())
        .invoke_handler(tauri::generate_handler![
            list_devices,
            start_processing,
            stop_processing,
            set_params,
            get_params,
            get_levels,
            get_status,
            start_auto_optimize,
            finish_auto_optimize,
            open_vb_cable_download,
            rename_virtual_mic,
            restore_virtual_mic_name
        ])
        .run(tauri::generate_context!())
        .expect("error while running WAHBxMic");
}
