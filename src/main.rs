#![cfg_attr(not(test), windows_subsystem = "windows")]
mod audio;
mod engine;
mod media;
#[cfg(test)]
mod tests;
mod tracks;
mod ui;
fn main() {
    if std::env::args().nth(1).as_deref() == Some("--native-worker") {
        if let Err(e) = engine::run(&std::env::args().skip(2).collect::<Vec<_>>()) {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
        return;
    }
    ui::run()
}
mod desktop;
