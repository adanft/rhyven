<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
    <img src="assets/logo-light.svg" alt="Rhyven" width="320">
  </picture>
</h1>

A complete desktop shell for Hyprland that keeps it simple: bar, launcher, files, notifications
and lock screen in one program, with good defaults and few options. Written in Rust without
third-party crates.

![The desktop with the bar, the file manager and a notification](docs/screenshots/desktop.webp)

- **Bar** with workspaces, system readings, media and tray
- **Notifications** with history and do-not-disturb
- **Launcher**, **control center** and **calendar**
- **File manager** with trash, drives, archives and undo
- **Lock screen**, power menu and Bluetooth pairing
- **Wallpapers**, **screenshots** and **themes**
- **Settings** for the bar, the lock and your default applications
- Optional **polkit** authentication agent

Made for Hyprland on Arch Linux and its derivatives. It is still young:
[tell me what fails](https://github.com/adanft/rhyven/issues).

| | | |
| :---: | :---: | :---: |
| ![Launcher](docs/screenshots/launcher.webp)<br>Launcher | ![Notifications](docs/screenshots/notifications.webp)<br>Notifications | ![Settings](docs/screenshots/settings.webp)<br>Settings |
| ![Themes](docs/screenshots/themes.webp)<br>Themes | ![Wallpapers](docs/screenshots/wallpapers.webp)<br>Wallpapers | ![Lock screen](docs/screenshots/lock.webp)<br>Lock screen |

## Install

```sh
sudo pacman -S hyprland wayland libglvnd pango cairo libxkbcommon glib2 librsvg \
               libpng libjpeg-turbo libwebp libwireplumber pam polkit \
               ttf-nerd-fonts-symbols noto-fonts adwaita-icon-theme xdg-utils \
               rust gcc binutils pkgconf git
```

Optional:

```sh
sudo pacman -S pipewire-pulse wireplumber  # sound
sudo pacman -S networkmanager              # Wi-Fi and Ethernet
sudo pacman -S bluez                       # Bluetooth
sudo pacman -S power-profiles-daemon       # power profiles
sudo pacman -S grim slurp wl-clipboard     # screenshots
sudo pacman -S gvfs udisks2                # mounting drives in the file manager
sudo pacman -S noto-fonts-emoji            # emoji
sudo pacman -S accountsservice             # your name and portrait
```

Turn on the network and Bluetooth services if you installed them. Skip NetworkManager if
something else manages your network:

```sh
sudo systemctl enable --now NetworkManager
sudo systemctl enable --now bluetooth
```

Build and install:

```sh
git clone https://github.com/adanft/rhyven.git
cd rhyven
./install.sh
```

To update, run `git pull` and `./install.sh` again, then log out and back in. To uninstall,
delete [these files](docs/USAGE.md#where-things-are-kept).

## Start

In `hyprland.lua`:

```lua
hl.on("hyprland.start", function()
    hl.exec_cmd("rhyven")
    hl.exec_cmd("rhyven polkit")
end)

hl.bind("SUPER + D", hl.dsp.exec_cmd("rhyven launcher"))
hl.bind("SUPER + E", hl.dsp.exec_cmd("rhyven files"))
hl.bind("SUPER + T", hl.dsp.exec_cmd("rhyven theme"))
hl.bind("SUPER + B", hl.dsp.exec_cmd("rhyven wallpaper"))
hl.bind("SUPER + X", hl.dsp.exec_cmd("rhyven powermenu"))
hl.bind("Print", hl.dsp.exec_cmd("rhyven screenshot"))
```

The control center, notifications and calendar open from the bar, and settings from the control
center. `rhyven polkit` asks for your password when an application needs it; leave that line out
if you run another agent, and see [its current limits](docs/USAGE.md#authentication-agent).

| Command | Opens |
| --- | --- |
| `rhyven` | Bar, notifications, wallpaper and tray |
| `rhyven launcher` | Applications |
| `rhyven files` | File manager |
| `rhyven controlcenter` | Network, Bluetooth, sound, brightness and media |
| `rhyven notifications` | Notification history |
| `rhyven calendar` | Calendar |
| `rhyven settings` | Settings |
| `rhyven wallpaper` | Wallpapers, from `~/Wallpapers` |
| `rhyven theme` | Themes |
| `rhyven screenshot` | Screenshot options |
| `rhyven powermenu` | Suspend, log out, reboot or power off |
| `rhyven lock` | Lock screen |
| `rhyven polkit` | Authentication agent, optional |

## Configure

Run `rhyven settings`, or edit the files in `~/.config/rhyven/`:

| File | What it sets |
| --- | --- |
| `bar.toml` | Modules, groups and shape of the bar |
| `rhyven.toml` | Language, font and automatic lock |
| `themes.json` | Your own themes, in place of the built-in ones |

## Documentation

- [Usage](docs/USAGE.md): features, settings, keys and troubleshooting
- [Developing](docs/DEVELOPING.md): how the code is organized

## Credits

Shell inspiration: [Noctalia](https://github.com/noctalia-dev/noctalia) and
[Dux Modular Shell](https://github.com/duxlabs-dev/dux-shell).

Lock-screen inspiration: [swaylock](https://github.com/swaywm/swaylock) and
[hyprlock](https://github.com/hyprwm/hyprlock).

## License

[MIT](LICENSE)
