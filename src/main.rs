//! Daedalus API: an HTTP client on the Daedalus platform. Collections and
//! environments are TOML files in the user's data folder; requests go out
//! through the system `curl`.

// Release builds on Windows: no console window behind the app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod model;
mod send;
mod store;

/// The brand accent (#FF6A3D): the logo, selections and highlights.
pub const ACCENT: egui::Color32 = egui::Color32::from_rgb(255, 106, 61);

/// [`ACCENT`] at `alpha` for tinted fills.
pub fn accent_tint(alpha: u8) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(255, 106, 61, alpha)
}

fn main() -> eframe::Result {
    if std::env::args().skip(1).any(|a| a == "-h" || a == "--help") {
        println!(
            "Usage: daedalus-api\n\nAn HTTP client: collections, environments, history, curl import."
        );
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Daedalus API")
            .with_app_id("dev.daedalus.API")
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../brand/icon-256.png"))
                    .unwrap_or_default(),
            )
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    eframe::run_native(
        "Daedalus API",
        options,
        Box::new(|cc| Ok(Box::new(app::ApiApp::new(&cc.egui_ctx)))),
    )
}
