mod desktop_activation;
mod feature;
mod runtime;
mod ui;

pub(crate) fn run() -> Result<(), String> {
    runtime::run()
}
