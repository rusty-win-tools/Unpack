#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod archive;
mod create;
mod safe;

#[cfg(test)]
mod tests;

fn main() {
    pulse_ui::run("Unpack", |cc, shell| {
        let paths = std::env::args_os().skip(1).map(Into::into).collect();
        app::Unpack::new(&cc.egui_ctx, shell, paths)
    });
}
