mod cli;
mod features;
mod platform;
mod render;
mod runtime;
mod shared;
mod theme;

fn main() {
    let command = match cli::parse(std::env::args().skip(1)) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("rhyven: {error}\n\n{}", cli::USAGE);
            std::process::exit(2);
        }
    };
    match command {
        cli::Command::Help => {
            println!("{}", cli::USAGE);
            return;
        }
        cli::Command::Version => {
            println!("rhyven {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        _ => {}
    }
    // Here rather than inside the resident runtime, because every overlay this shell opens is
    // another process entering through this same function, and each of them had its own reasons
    // to be unable to say anything. Their standard error is the resident shell's, which is the
    // compositor's — the descriptor this file exists because nobody reads.
    platform::log::open_file();

    match command {
        cli::Command::Help | cli::Command::Version => unreachable!(),
        cli::Command::AuthAgent => {
            if let Err(error) = runtime::auth_agent::run() {
                platform::log::line(platform::log::Level::Error, "polkit.exit", &error);
                std::process::exit(1);
            }
        }
        cli::Command::Service => {
            platform::memory::configure_large_buffer_reclaim();
            if let Err(error) = features::notifications::service::run() {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Notifications => {
            if let Err(error) = run_overlay_for(
                platform::control::Command::ControlCenter,
                Some(
                    features::controlcenter::model::Tab::Notifications
                        .token()
                        .to_owned(),
                ),
                move |control| {
                    features::controlcenter::run(
                        None,
                        None,
                        Some(features::controlcenter::model::Tab::Notifications),
                        control,
                    )
                },
            ) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Launcher => {
            if let Err(error) = run_overlay(
                platform::control::Command::Launcher,
                features::launcher::run,
            ) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Screenshot => {
            if let Err(error) = run_overlay(
                platform::control::Command::Screenshot,
                features::screenshot::run,
            ) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Wallpaper => {
            if let Err(error) = run_overlay(
                platform::control::Command::Wallpaper,
                features::wallpaper::run,
            ) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::PowerMenu => {
            if let Err(error) = run_overlay(
                platform::control::Command::PowerMenu,
                features::powermenu::run,
            ) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Settings => {
            if let Err(error) = run_overlay(
                platform::control::Command::Settings,
                features::settings::run,
            ) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Files { folder } => {
            // Not through `run_overlay`: a window is not a panel, and a second one is a second one.
            if let Err(error) = features::files::run(folder) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::FilesSelect { files } => {
            if let Err(error) = features::files::run_selecting(files) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::FilesService => {
            if let Err(error) = features::files::service::run() {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Calendar { anchor } => {
            if let Err(error) = run_overlay(platform::control::Command::Calendar, move |control| {
                features::calendar::run(anchor, control)
            }) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Lock { ready_fd } => {
            // Not through `run_overlay`: a lock is not an overlay and must not be dismissible by
            // a second invocation, so it guards itself and never gives its slot away.
            if let Err(error) = runtime::lock::run(ready_fd) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::TrayMenu {
            service,
            path,
            anchor,
        } => {
            let target = features::traymenu::MenuTarget {
                service,
                path,
                anchor,
            };
            // The item's identity rides with the slot request, so the holder can tell "press
            // me again" from "open the other icon's menu" — the first toggles closed, the
            // second replaces in the same press.
            let identity = format!("{}\n{}", target.service, target.path);
            let started = run_overlay_for(
                platform::control::Command::TrayMenu,
                Some(identity),
                move |control| features::traymenu::run(target, control),
            );
            if let Err(error) = started {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::ControlCenter {
            anchor_x,
            bar_bottom,
            tab,
        } => {
            // The tab it opens on is its identity, so pressing one bar module twice closes the
            // panel and pressing a different one replaces it on that tab in one press.
            let identity = Some(
                tab.unwrap_or(features::controlcenter::model::Tab::Home)
                    .token()
                    .to_owned(),
            );
            if let Err(error) = run_overlay_for(
                platform::control::Command::ControlCenter,
                identity,
                move |control| features::controlcenter::run(anchor_x, bar_bottom, tab, control),
            ) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::ScreenshotCapture {
            target,
            include_cursor,
            delay_seconds,
            output_name,
        } => {
            features::screenshot::run_capture(&target, include_cursor, delay_seconds, output_name);
        }
        cli::Command::ThemeSelector => {
            if let Err(error) = run_overlay(
                platform::control::Command::ThemeSelector,
                features::themeselector::run,
            ) {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::ThemeList => {
            let selected = platform::preferences::theme_key();
            for theme in platform::preferences::catalogue().themes() {
                // The selected one is marked rather than listed separately, so the output stays
                // one line per theme and remains readable by a script.
                let marker = if selected.as_deref() == Some(theme.key()) {
                    "*"
                } else {
                    " "
                };
                println!("{marker} {}\t{}", theme.key(), theme.label());
            }
        }
        cli::Command::ThemeSet(name) => {
            let catalogue = platform::preferences::catalogue();
            match catalogue.find(&name) {
                Some(theme) => match platform::preferences::apply_theme(theme) {
                    Ok(()) => println!("{}", theme.key()),
                    Err(error) => {
                        platform::error_notification::notify("Theme selector", &error);
                        eprintln!("rhyven: {error}");
                        std::process::exit(1);
                    }
                },
                None => {
                    eprintln!(
                        "rhyven: unknown theme `{name}`; run `rhyven theme list` to list them"
                    );
                    std::process::exit(1);
                }
            }
        }
        cli::Command::ResolveIcon(icon_name) => match platform::icon::resolve(&icon_name, 40) {
            Ok(Some(path)) => println!("{}", path.display()),
            Ok(None) => std::process::exit(2),
            Err(error) => {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        },
        cli::Command::DecodeIcon(icon_path) => match platform::icon::decode(&icon_path, 40, 40) {
            Ok(_) => (),
            Err(error) => {
                eprintln!("rhyven: {error}");
                std::process::exit(1);
            }
        },
        cli::Command::ListStreams => {
            let helpers = platform::process::Helpers::default();
            for stream in platform::audio::streams(&helpers) {
                println!(
                    "{}\t{}\tvol={}{}\tbinary={}\ticon={}\tmedia={}",
                    stream.id,
                    stream.name,
                    stream.volume,
                    if stream.muted { " muted" } else { "" },
                    stream.binary.as_deref().unwrap_or("-"),
                    stream.icon_name.as_deref().unwrap_or("-"),
                    stream.media.as_deref().unwrap_or("-"),
                );
            }
        }
        cli::Command::ListApps => {
            for app in platform::apps::discover() {
                println!("{}\t{}", app.id, app.name);
            }
        }
    }
}

/// Claims the overlay slot for `command`, and starts the feature if this process won it.
///
/// The feature arrives as a closure rather than being looked up from the command, because one of
/// them needs an argument the slot cannot carry: which tray item's menu to show is this process's
/// own business, while the slot only decides whether a second press closes the first overlay.
fn run_overlay(
    command: platform::control::Command,
    start: impl FnOnce(platform::control::Server) -> Result<(), String>,
) -> Result<(), String> {
    run_overlay_for(command, None, start)
}

fn run_overlay_for(
    command: platform::control::Command,
    identity: Option<String>,
    start: impl FnOnce(platform::control::Server) -> Result<(), String>,
) -> Result<(), String> {
    match platform::control::acquire(command, identity.as_deref())? {
        platform::control::Acquire::Existing => Ok(()),
        platform::control::Acquire::Owner(control) => start(control),
    }
}
