mod app;
mod input_timing;
mod platform;
mod render;
mod ui;

fn main() {
    if let Err(error) = app::App::run() {
        eprintln!("wayface: {error}");
        std::process::exit(1);
    }
}
