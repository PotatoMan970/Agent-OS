//! Rust/WebAssembly client for Agent OS.

mod api;
mod app;
mod home;
mod live;
mod markdown;
mod pwa;
mod robot;
mod views;

use wasm_bindgen::prelude::*;

/// Browser entry point. `wasm-bindgen` runs this when `boot.js` calls `init()`.
#[wasm_bindgen(start)]
pub fn start() -> Result<(), JsValue> {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(app::App);
    Ok(())
}
