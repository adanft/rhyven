mod desktop_activation;
mod feature;
mod scene;
mod ui;

pub(crate) fn run() -> Result<(), String> {
    crate::runtime::overlay::OverlaySession::new(feature::LauncherFeature::new(
        crate::platform::apps::discover(),
    ))
    .run()
}
