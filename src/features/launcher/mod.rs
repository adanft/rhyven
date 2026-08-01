mod desktop_activation;
mod runtime;
mod ui;

pub(crate) fn run() -> Result<(), String> {
    runtime::run()
}
