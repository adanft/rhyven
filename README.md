# Rhyven

A Wayland desktop shell for Hyprland, written in Rust 2024 without third-party
Rust crates. It runs inside your compositor, not in place of it.

Rhyven provides a status bar, notifications, an application launcher, a control
center, a system tray, Bluetooth pairing, a lock screen, wallpapers, screenshots,
a power menu, themes, and an optional polkit authentication agent.

**Hyprland on Arch Linux is the current target.** Other distributions and
compositors are not validated. Rhyven uses system libraries and desktop services;
it is not dependency-free.

---

## Install

On Arch Linux, install Hyprland and the linked libraries:

```sh
sudo pacman -S hyprland wayland libglvnd pango cairo libxkbcommon glib2 \
               librsvg libpng libjpeg-turbo libwebp libwireplumber pam polkit
```

For audio controls and screenshots, also install:

```sh
sudo pacman -S pipewire wireplumber grim slurp wl-clipboard
```

Additional services for networking, Bluetooth and other controls are listed in
[Usage](docs/USAGE.md#requirements). Install **Symbols Nerd Font** for the shell's
icon glyphs; text uses system font fallback.

Download and install the x86-64 release:

```sh
curl -fsSL https://github.com/adanft/rhyven/releases/latest/download/rhyven-x86_64.tar.gz | tar xz
sudo install -m 755 rhyven /usr/local/bin/rhyven
sudo install -m 644 -o root -g root pam/rhyven /etc/pam.d/rhyven
```

This installs the program and its lock-screen PAM stack. Repeat these steps to
upgrade. All linked libraries, including polkit, are needed to load the binary;
running the authentication agent is optional.

### Build from source

After installing the libraries above:

```sh
sudo pacman -S rust gcc binutils pkgconf git
git clone https://github.com/adanft/rhyven.git
cd rhyven
./install.sh
```

Run `install.sh` as your regular user; it uses `sudo` only for installation.
It replaces `/usr/local/bin/rhyven` and `/etc/pam.d/rhyven`, and puts the file manager's
desktop entry and D-Bus service under `/usr/local/share`.
To build without installing, use `cargo build --release`; the binary is
`target/release/rhyven`.

---

## Start

Run `rhyven` once in your Wayland session for the bar, notification server,
wallpaper and tray. Rhyven ships no autostart file or systemd unit.

For a Hyprland version using `hyprland.lua`:

```lua
hl.on("hyprland.start", function()
    hl.exec_cmd("rhyven")
end)

hl.bind("SUPER + D", hl.dsp.exec_cmd("rhyven launcher"))
hl.bind("SUPER + B", hl.dsp.exec_cmd("rhyven wallpaper"))
hl.bind("SUPER + T", hl.dsp.exec_cmd("rhyven theme"))
hl.bind("SUPER + X", hl.dsp.exec_cmd("rhyven powermenu"))
hl.bind("Print", hl.dsp.exec_cmd("rhyven screenshot"))
```

The bar opens the control center, notification center and tray menus. Overlay
commands toggle their own panels. `rhyven lock` locks directly; automatic locking
depends on session services and your configuration.

If you want Rhyven to handle polkit prompts, start `rhyven polkit` separately
instead of another authentication agent. It is not a session lock, and its
live authentication integration has not yet been validated.

---

## Usage

**[Usage](docs/USAGE.md)** covers commands, features, configuration files,
themes, keyboard controls and troubleshooting. Start with the defaults;
the optional files in `~/.config/rhyven/` let you arrange the bar and set idle
and suspend locking policy.

---

## Credits

Shell inspiration: [Noctalia](https://github.com/noctalia-dev/noctalia),
[DankMaterialShell](https://github.com/AvengeMedia/DankMaterialShell), and
[myrk](https://github.com/adanft/myrk).

Lock-screen inspiration: [swaylock](https://github.com/swaywm/swaylock) and
[hyprlock](https://github.com/hyprwm/hyprlock).

## License

MIT. See [LICENSE](LICENSE).
