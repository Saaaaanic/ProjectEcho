#![cfg_attr(not(test), windows_subsystem = "windows")]
mod audio;
mod media;
#[cfg(test)]
mod tests;
mod ui;
fn main() {
    ui::run()
}
mod desktop;
