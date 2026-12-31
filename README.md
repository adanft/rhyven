# Rhyven

A desktop shell for Hyprland, written in Rust without third-party crates. It runs
inside your compositor, not in place of it.

- **Bar** with workspaces, system readings, media and tray
- **Notifications** with history and do-not-disturb
- **Launcher**, **control center** and **calendar**
- **File manager** with trash, drives, archives and undo
- **Lock screen**, power menu and Bluetooth pairing
- **Wallpapers**, **screenshots** and **themes**
- **Settings** for the bar, the lock and your default applications
- Optional **polkit** authentication agent

Hyprland on Arch Linux is the target. Other compositors and distributions have not
been tested.

## Install

Libraries, tools and the icon font:

```sh
sudo pacman -S hyprland wayland libglvnd pango cairo libxkbcommon glib2 librsvg \
               libpng libjpeg-turbo libwebp libwireplumber pam polkit \
               ttf-nerd-fonts-symbols rust gcc binutils pkgconf git
```

Optional, for what each one does:

```sh
sudo pacman -S pipewire wireplumber        # sound
sudo pacman -S networkmanager              # Wi-Fi and Ethernet
sudo pacman -S bluez                       # Bluetooth
sudo pacman -S power-profiles-daemon       # power profiles
sudo pacman -S grim slurp wl-clipboard     # screenshots
sudo pacman -S gvfs udisks2                # mounting drives in the file manager
```

Build and install:

```sh
git clone https://github.com/adanft/rhyven.git
cd rhyven
./install.sh
```

Run it as your user, without `sudo`: it asks for your password when it needs it. To
update, run `git pull` and `./install.sh` again.

| Installed | What it is |
| --- | --- |
| `/usr/local/bin/rhyven` | The program |
| `/etc/pam.d/rhyven` | Password check for the lock screen |
| `/usr/local/share/applications/rhyven-files.desktop` | The file manager in your launcher |
| `/usr/local/share/dbus-1/services/rhyven.FileManager1.service` | "Show in folder" from other programs |

To uninstall, delete those four files. Your settings stay in `~/.config/rhyven/`.

## Start

`rhyven` with no command runs the bar, notifications, wallpaper and tray. Start it with
your session and bind the rest to keys, in `hyprland.lua`:

```lua
hl.on("hyprland.start", function()
    hl.exec_cmd("rhyven")
end)

hl.bind("SUPER + D", hl.dsp.exec_cmd("rhyven launcher"))
hl.bind("SUPER + E", hl.dsp.exec_cmd("rhyven files"))
hl.bind("SUPER + L", hl.dsp.exec_cmd("rhyven lock"))
hl.bind("SUPER + X", hl.dsp.exec_cmd("rhyven powermenu"))
hl.bind("Print", hl.dsp.exec_cmd("rhyven screenshot"))
```

Do not run another notification server next to it.

| Command | Opens |
| --- | --- |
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

`rhyven polkit` is separate and optional: start it with your session only if you want it in
place of another authentication agent.

## Configure

Use `rhyven settings` for the language, font, bar, automatic lock and default applications.
Changes apply at once. The same settings are in these files, all of them optional:

| File in `~/.config/rhyven/` | What it sets |
| --- | --- |
| `bar.toml` | Modules, groups and shape of the bar |
| `rhyven.toml` | Language, font and automatic lock |
| `themes.json` | Your own themes, in place of the built-in ones |

## Documentation

- [Usage](docs/USAGE.md): every feature, setting and key, and what to check when
  something is missing
- [Developing](docs/DEVELOPING.md): how the code is organized

## Credits

Shell inspiration: [Noctalia](https://github.com/noctalia-dev/noctalia) and
[DankMaterialShell](https://github.com/AvengeMedia/DankMaterialShell).

Lock-screen inspiration: [swaylock](https://github.com/swaywm/swaylock) and
[hyprlock](https://github.com/hyprwm/hyprlock).

## License

[MIT](LICENSE)
