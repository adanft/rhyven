mod bar;
mod bluetooth;
mod cli;
mod features;
mod notification;
mod platform;
mod render;
mod runtime;
mod shared;
mod theme;

fn main() {
    let command = match cli::parse(std::env::args().skip(1)) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("wayface: {error}\n\n{}", cli::USAGE);
            std::process::exit(2);
        }
    };

    match command {
        cli::Command::Service => {
            if let Err(error) = notification::service::run() {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Notifications => {
            if let Err(error) = platform::notification_ipc::request_open_center() {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Launcher => {
            if let Err(error) = run_overlay(platform::control::Command::Launcher) {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Screenshot => {
            if let Err(error) = run_overlay(platform::control::Command::Screenshot) {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::Wallpaper => {
            if let Err(error) = run_overlay(platform::control::Command::Wallpaper) {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::PowerMenu => {
            if let Err(error) = run_overlay(platform::control::Command::PowerMenu) {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::ControlCenter => {
            if let Err(error) = run_overlay(platform::control::Command::ControlCenter) {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::ThemeSelector => {
            if let Err(error) = run_overlay(platform::control::Command::ThemeSelector) {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        }
        cli::Command::ThemeList => {
            let selected = platform::preferences::theme();
            for theme in theme::ThemeId::ALL {
                // The selected one is marked rather than listed separately, so the output stays
                // one line per theme and remains readable by a script.
                let marker = if Some(theme) == selected { "*" } else { " " };
                println!("{marker} {}\t{}", theme.key(), theme.label());
            }
        }
        cli::Command::ThemeSet(name) => match theme::ThemeId::parse(&name) {
            Some(theme) if platform::preferences::apply_theme(theme).is_some() => {
                println!("{}", theme.key());
            }
            Some(_) => {
                eprintln!("wayface: unable to write the theme preference");
                std::process::exit(1);
            }
            None => {
                eprintln!("wayface: unknown theme `{name}`; run `wayface theme` to list them");
                std::process::exit(1);
            }
        },
        cli::Command::ResolveIcon(icon_name) => match platform::icon::resolve(&icon_name, 40) {
            Ok(Some(path)) => println!("{}", path.display()),
            Ok(None) => std::process::exit(2),
            Err(error) => {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        },
        cli::Command::DecodeIcon(icon_path) => match platform::icon::decode(&icon_path, 40, 40) {
            Ok(_) => (),
            Err(error) => {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        },
        cli::Command::ListApps => {
            for app in platform::apps::discover() {
                println!("{}\t{}", app.id, app.name);
            }
        }
    }
}

fn run_overlay(command: platform::control::Command) -> Result<(), String> {
    match platform::control::acquire(command)? {
        platform::control::Acquire::Existing => Ok(()),
        platform::control::Acquire::Owner(control) => match command {
            platform::control::Command::Launcher => features::launcher::run(control),
            platform::control::Command::Screenshot => features::screenshot::run(control),
            platform::control::Command::Wallpaper => features::wallpaper::run(control),
            platform::control::Command::PowerMenu => features::powermenu::run(control),
            platform::control::Command::ThemeSelector => features::themeselector::run(control),
            platform::control::Command::ControlCenter => features::controlcenter::run(control),
        },
    }
}
