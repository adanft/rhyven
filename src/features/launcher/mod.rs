mod desktop_activation;
mod feature;
mod scene;
mod ui;

pub(crate) use ui::theme::PANEL_BORDER;

pub(crate) fn run(control: crate::platform::control::Server) -> Result<(), String> {
    crate::runtime::overlay::OverlaySession::with_control(
        feature::LauncherFeature::new(crate::platform::apps::discover()),
        control,
    )
    .run()
}
