mod desktop_activation;
mod feature;
mod scene;
mod ui;

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    crate::runtime::overlay::OverlaySession::with_control(
        feature::LauncherFeature::new(crate::platform::apps::discover())
            .with_language(crate::platform::preferences::session_config().language()),
        control,
    )
    .run()
}
