#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    #[cfg(not(target_os = "android"))]
    cargosat_app::run_desktop();
}
