mod app;
mod diagnostic;
mod input_timing;
mod platform;
mod render;
mod ui;

fn main() {
    if let Some(icon_name) = std::env::args()
        .skip(1)
        .find_map(|argument| argument.strip_prefix("--resolve-icon=").map(str::to_owned))
    {
        match platform::icon::resolve(&icon_name, 40) {
            Ok(Some(path)) => println!("{}", path.display()),
            Ok(None) => std::process::exit(2),
            Err(error) => {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        }
        return;
    }
    if let Some(icon_path) = std::env::args().skip(1).find_map(|argument| {
        argument
            .strip_prefix("--decode-icon=")
            .map(std::path::PathBuf::from)
    }) {
        match platform::icon::decode(&icon_path, 40, 40) {
            Ok(_) => return,
            Err(error) => {
                eprintln!("wayface: {error}");
                std::process::exit(1);
            }
        }
    }
    if std::env::args().nth(1).as_deref() == Some("--list-apps") {
        for app in platform::apps::discover() {
            println!("{}\t{}", app.id, app.name);
        }
        return;
    }
    if let Err(error) = app::App::run() {
        eprintln!("wayface: {error}");
        std::process::exit(1);
    }
}
