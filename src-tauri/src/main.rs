#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::Serialize;

#[derive(Serialize)]
struct Row {
    id: u32,
    name: String,
    size: u64,
}

const TOTAL: u32 = 100_000;

/// Prototype: the list lives in Rust, the UI asks for the visible window only.
#[tauri::command(async)]
fn proto_rows(offset: u32, limit: u32) -> (u32, Vec<Row>) {
    let end = offset.saturating_add(limit.min(500)).min(TOTAL);
    let rows = (offset..end)
        .map(|id| Row { id, name: format!("보고서 📁 {id:06}.pptx"), size: u64::from(id) * 1021 })
        .collect();
    (TOTAL, rows)
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![proto_rows])
        .run(tauri::generate_context!())
        .expect("failed to start Folderai");
}
