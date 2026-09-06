# Rhyven

A session-scoped Wayland shell client for Hyprland, written in Rust 2024 with no
third-party Rust crates. It is not a compositor, a display manager, or a
privileged daemon: it is a client of a compositor somebody else wrote, and every
system library it touches is reached through explicit FFI it maintains by hand.

It is two shapes of process. One resident service stays up for the session and
owns everything that has to be there when nobody asked — the bar, the
notification server, the wallpaper. Everything a person opens deliberately is a
short-lived process of its own, one per invocation, that exits when dismissed.
The lock screen is a third shape, living exactly as long as the screen is
covered.

---

## What it does

A status bar, notifications, a launcher, a control center, a lock screen, a
wallpaper gallery, screenshots, a power menu and a tray. The pieces a desktop
actually needs, and nothing else.

**Why it exists.** Most Wayland shells are built on a runtime — a JavaScript
engine, a QML scene graph, a widget toolkit — and pay for it in memory and
wakeups whether or not you use what it gives you. They also tend to grow: a
hundred configuration keys, a plugin system, four ways to arrange the same
thing. Rhyven takes the other side of both trades.

- **Performance and resource use come first.** No runtime, no garbage
  collector, no third-party Rust crates. One event loop that sleeps until
  something happens, never polls, and never blocks on a render. Blocking work
  runs on threads that wake the loop with an `eventfd` and are dropped if their
  answer arrives late.
- **Only the indispensable features.** What a module *shows* is not
  configurable, and there is no format string. You choose which modules exist
  and where they sit; everything else is decided once, in the shell, so it is
  decided consistently.
- **The long-term goal is Wayland with no dependencies.** Every system library
  here is reached through hand-written FFI rather than a binding crate, which is
  the first step. The direction is fewer of them, not more.

**What is actually supported today: Hyprland on Arch Linux.** That is what this
is developed and used on. It may well run elsewhere — nothing in it is
Arch-specific — but nobody has checked, and this README will not claim it until
somebody has.

---

## Quick start

Rhyven runs on Hyprland. Install it and the libraries Rhyven draws with:

```sh
sudo pacman -S hyprland wayland libglvnd pango cairo libxkbcommon glib2 \
               librsvg libpng libjpeg-turbo libwebp libwireplumber pam polkit \
               pipewire wireplumber grim slurp wl-clipboard
```

Then install Rhyven itself:

```sh
curl -fsSL https://github.com/adanft/rhyven/releases/latest/download/rhyven-x86_64.tar.gz | tar xz
sudo install -m 755 rhyven /usr/local/bin/rhyven
sudo install -m 644 -o root -g root pam/rhyven /etc/pam.d/rhyven
```

Two files: the program, and the small file the lock screen needs to check your
password. Run the same three lines again to upgrade.

`pipewire` and `wireplumber` are what the volume controls talk to, and
`grim slurp wl-clipboard` are only used by screenshots. Optional runtime services
can degrade individual features — the list is in
[docs/USAGE.md](docs/USAGE.md#requirements).

Linked shared libraries, including `polkit-agent-1` and `polkit-gobject-1`, are
required to load every command in the binary. `rhyven auth-agent` itself is an
optional, separately started process; nothing starts it automatically. See the
[authentication agent contract](docs/authentication-backend.md) for controls,
limitations, and the remaining live-session validation boundary.

---

## Building it yourself

If there is no release for your machine, or you want to change something:

```sh
sudo pacman -S rust gcc binutils pkgconf
git clone https://github.com/adanft/rhyven.git
cd rhyven
./install.sh
```

`install.sh` compiles and installs the same two files. It asks for your password
on those two steps only — do not run the whole thing with `sudo`, or the build
ends up owned by root.

To build without installing, `cargo build --release` leaves the program in
`target/release/rhyven`.

[docs/DEVELOPING.md](docs/DEVELOPING.md) covers the architecture, the tests, and
how to add a bar module.

---

## Hyprland configuration

Rhyven does not start itself. Add it to `hyprland.lua`:

```lua
hl.on("hyprland.start", function()
	hl.exec_cmd("rhyven")
end)
```

Then give a key to the five things the bar cannot open:

```lua
local main_mod = "SUPER"
local rhyven = "rhyven"

hl.bind(main_mod .. " + D", hl.dsp.exec_cmd(rhyven .. " launcher"))
hl.bind(main_mod .. " + B", hl.dsp.exec_cmd(rhyven .. " wallpaper"))
hl.bind(main_mod .. " + T", hl.dsp.exec_cmd(rhyven .. " theme"))
hl.bind(main_mod .. " + X", hl.dsp.exec_cmd(rhyven .. " powermenu"))
hl.bind("Print",            hl.dsp.exec_cmd(rhyven .. " screenshot"))
```

That is all. The control center, the notification center and tray menus are a
click away on the bar, and the lock screen comes up on its own after a while
idle, before the machine sleeps, and whenever the power menu asks for it.

Each key is a toggle: press it again and what it opened closes.

### Sharing the theme with Hyprland

Pick a theme and Rhyven writes the colours to `~/.config/hypr/rhyven.lua`, so
your window borders can follow it. Read them like this:

```lua
local ok, theme = pcall(require, "rhyven")
theme = ok and theme or {}

hl.config({
	general = {
		col = {
			active_border   = theme.primary or "rgb(cba6f7)",
			inactive_border = theme.outline or "rgb(45475a)",
		},
	},

	misc = {
		background_color = theme.shadow or "rgb(11111b)",
	},
})
```

Three colours: `primary` for what is active, `outline` for borders, `shadow`
for the ground behind everything. The fallbacks cover the first run, before you
have picked a theme. Rhyven rewrites that file every time, so keep nothing of
your own in it.

---

## Features

| | How it opens |
| --- | --- |
| **Status bar** | Always on. Three lanes, 18 modules, one bar per output |
| **Notification server** | Toasts arrive on their own; the center opens from the bar's bell |
| **Control center** | The bar — `control-center`, or `wifi` / `bluetooth` / `sound` / `microphone` / `backlight` straight onto their own card |
| **Tray** | The bar. A StatusNotifier watcher and host, plus a BlueZ pairing agent |
| **Lock screen** | On its own: idle, before suspend, or any logind lock request |
| **Application launcher** | `rhyven launcher` |
| **Screenshots** | `rhyven screenshot` |
| **Wallpaper gallery** | `rhyven wallpaper` |
| **Power menu** | `rhyven powermenu` |
| **Themes** | `rhyven theme`, or the chooser |

One thing the table cannot show: on the bar, **the left button opens where a
thing is adjusted and the right button acts on it right there**. Right-click
`sound` and it mutes instead of opening a panel, and the wheel moves the level.

[docs/USAGE.md](docs/USAGE.md) has the rest — every module, every key, and what
to check when something is missing.

---

## Configuration

Two optional files in `~/.config/rhyven/`:

| File | Decides |
| --- | --- |
| `bar.toml` | Which modules the bar shows, in which lane, and how it sits |
| `rhyven.toml` | After how long the screen locks itself, and whether sleep waits for it |

Neither is required — without them Rhyven uses its own answers. A setting it
does not recognise costs you that one setting, never the whole file. Restart
`rhyven` to apply a change.

Every setting is in [docs/USAGE.md](docs/USAGE.md#configuration-files).

---

## What is supported, and what could be

| | |
| --- | --- |
| **Hyprland on Arch Linux** | Where Rhyven is built and used every day |
| Other distributions | Untested. Nothing here is Arch-specific, but nobody has tried |
| Sway, river, Wayfire | Not yet. The bar and overlays would work; the workspace module speaks Hyprland's own language and needs a translation first |
| niri, KDE, GNOME | Further out |

Less is tied to Hyprland than it looks. Only three things speak to it directly:
the workspaces, the window title, and the way overlays hold focus. Everything
else is standard Wayland.

**If people want this on their compositor, that is where it goes next.** Longer
term, the goal from the top of this page: fewer dependencies, not more.

Issues and pull requests are welcome. Reports from other distributions are the
most useful thing right now — "it works on Arch" is all anyone knows so far.

---

## Documentation

| | |
| --- | --- |
| **[docs/USAGE.md](docs/USAGE.md)** | The full manual: every module, every key, troubleshooting |
| **[docs/DEVELOPING.md](docs/DEVELOPING.md)** | Working on the source |
| **[AGENTS.md](AGENTS.md)** | The rules this codebase is held to |
| **[docs/plans/](docs/plans/)** | Phase plans for the notification server and the bar |

---

## Credits

Rhyven reimplements everything in its own architecture and distributes no
third-party code.

**Shell Inspiration**

- **[Noctalia](https://github.com/noctalia-dev/noctalia)**
- **[DankMaterialShell](https://github.com/AvengeMedia/DankMaterialShell)**
- **[myrk](https://github.com/adanft/myrk)**

**Lock screen Inspiration**

- **[swaylock](https://github.com/swaywm/swaylock)**
- **[hyprlock](https://github.com/hyprwm/hyprlock)**

---

## License

MIT. See [LICENSE](LICENSE).
