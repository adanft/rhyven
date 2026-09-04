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

A status bar, notifications, a launcher, a control centre, a lock screen, a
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

## Requirements

A compositor implementing `zwlr_layer_shell_v1` (the bar and every overlay) and
`ext-session-lock-v1` (the lock screen). Hyprland provides both. Neither has a
substitute here.

On Arch Linux, everything Rhyven needs to run, in one command:

```sh
sudo pacman -S hyprland wayland libglvnd pango cairo libxkbcommon glib2 \
               librsvg libpng libjpeg-turbo libwebp libwireplumber pam \
               pipewire wireplumber grim slurp wl-clipboard
```

Two package names do not match what they provide, if you are checking what you
already have or packaging this elsewhere: EGL and GLESv2 come from `libglvnd`,
and `glib2` covers all three of GLib, GIO and GObject.

Every optional protocol degrades exactly one feature and nothing else — a
missing one is never a startup failure. The full list is in
[docs/USAGE.md](docs/USAGE.md#requirements).

---

## Install

A binary release is planned, and when it arrives this section is one download.
Until then Rhyven is compiled on the machine that runs it, so start with
[Building it yourself](#building-it-yourself) for the toolchain, then:

```sh
git clone https://github.com/adanft/rhyven.git
cd rhyven
./install.sh
```

Compiling takes a few minutes the first time, and there is nothing to configure
before it. `install.sh` then installs two files, asking for `sudo` as it goes:

| | |
| --- | --- |
| `/usr/local/bin/rhyven` | The binary |
| `/etc/pam.d/rhyven` | The PAM stack the lock screen asks for |

Both are replaced whole on every run, so re-running it is how you upgrade.
Nothing else is touched — no unit files, no autostart, no config written behind
your back.

The PAM stack is one line, `auth include login`, which defers to whatever your
distribution already decided a login is. Without it the lock screen falls back
to the `login` stack directly and says so in its log, so a failed install there
costs you a log line rather than a locked-out session.

> `install.sh` writes it root-owned and `644` deliberately. If you ever place
> that file by hand, do the same — a file under `/etc/pam.d` that the logged-in
> user can edit is precisely the door a lock screen exists to close.

---

## Building it yourself

Compiling needs a toolchain on top of the libraries above:

```sh
sudo pacman -S rust gcc binutils pkgconf
```

`./install.sh` does the rest. To build without installing, or to run a change
before it goes anywhere:

```sh
cargo build --release        # the binary lands in target/release/rhyven
./target/release/rhyven      # run it without installing anything
```

If the build fails on a missing library, check what actually resolves before
reading the error twice:

```sh
pkg-config --modversion wayland-client wayland-egl egl glesv2 pango pangocairo \
  cairo xkbcommon glib-2.0 gio-2.0 gobject-2.0 librsvg-2.0 libpng libturbojpeg \
  libwebp wireplumber-0.5 pam
```

Every one of those must print a version. A missing library is a far more common
cause of a failed build or a failed start than a bug.

There is one C file in the tree — `src/platform/icon/png_rows.c` — which
`build.rs` compiles and links statically. That is why the toolchain includes
`gcc`, `binutils` and `pkgconf` even though this is a Rust project.

Before submitting a change, all four of these must pass:

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build
```

[docs/DEVELOPING.md](docs/DEVELOPING.md) covers the architecture, the event
loop, the test seams, and how to add a bar module.

---

## Hyprland configuration

Rhyven ships no autostart. Start the resident service from `hyprland.lua`:

```lua
hl.on("hyprland.start", function()
	hl.exec_cmd("rhyven")
end)
```

Then bind the five things nothing else opens for you:

```lua
local main_mod = "SUPER"
local rhyven = "rhyven"

hl.bind(main_mod .. " + D", hl.dsp.exec_cmd(rhyven .. " launcher"))
hl.bind(main_mod .. " + B", hl.dsp.exec_cmd(rhyven .. " wallpaper"))
hl.bind(main_mod .. " + T", hl.dsp.exec_cmd(rhyven .. " theme"))
hl.bind(main_mod .. " + X", hl.dsp.exec_cmd(rhyven .. " powermenu"))
hl.bind("Print",            hl.dsp.exec_cmd(rhyven .. " screenshot"))
```

Nothing else is needed. The control centre, the notification centre and tray
menus are a press away on the bar, and the lock screen arrives on its own — on
idle, before suspend, and whenever anything asks logind to lock the session.

Each of the five is a **toggle**: running it while it is already open dismisses
it, because there is one control slot per command.

### Sharing the theme with Hyprland

Rhyven draws its own surfaces, but window borders belong to the compositor. On
every theme change it writes `~/.config/hypr/rhyven.lua` and asks Hyprland to
reload, so the borders follow whichever palette is selected.

From `hyprland.lua`, `require` it:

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

That is all three roles: the two border tones under `general.col`, and the
ground behind everything under `misc.background_color` — what you see on an
empty workspace, where Rhyven's own wallpaper is not covering it.

`pcall` rather than a bare `require` because the file does not exist until a
theme has been applied at least once, and a missing theme should cost you the
colours rather than the whole config.

The file is a Lua module returning three roles — named for the job rather than
the shade, so a config reading `theme.primary` keeps meaning the same thing when
the palette changes under it:

```lua
return {
	primary = "rgb(cba6f7)",   -- the active tone
	outline = "rgb(45475a)",   -- borders and separators
	shadow  = "rgb(11111b)",   -- the floor everything sits on
}
```

Three and not eleven because these are the colours a compositor config sets.
Rhyven paints its own panels and its own lock screen, so the rest of the palette
has no reader out here, and a generated file carrying values nobody names is
values that go stale unnoticed.

It is rewritten whole on every change and carries a header saying so — put
nothing of your own in it.

---

## Features

| | How it opens |
| --- | --- |
| **Status bar** | Always on. Three lanes, 18 modules, one bar per output |
| **Notification server** | Toasts arrive on their own; the centre opens from the bar's bell |
| **Control centre** | The bar — `control-center`, or `wifi` / `bluetooth` / `sound` / `microphone` / `backlight` straight onto their own card |
| **Tray** | The bar. A StatusNotifier watcher and host, plus a BlueZ pairing agent |
| **Lock screen** | On its own: idle, before suspend, or any logind lock request |
| **Application launcher** | `rhyven launcher` |
| **Screenshots** | `rhyven screenshot` |
| **Wallpaper gallery** | `rhyven wallpaper` |
| **Power menu** | `rhyven powermenu` |
| **Themes** | `rhyven theme`, or the chooser |

Two things are worth knowing before the manual. On the bar, **left press opens
the place a thing is adjusted and right press acts in place** — right-pressing
`sound` mutes it rather than raising a panel, and the wheel moves the level.
And the lock screen forks its password checker **before** this process connects
to Wayland, so the process that draws never loads a PAM module.

[docs/USAGE.md](docs/USAGE.md) documents all of it — every module, every key,
every configuration measure, and what to check when something is missing.


## Configuration

Two optional files in `$XDG_CONFIG_HOME/rhyven/` (`~/.config/rhyven/`), read by
a bounded subset of TOML written by hand, because this project ships no
third-party crates. Two rules hold for both:

- **An absent file is the shell's own answer.** Not an error.
- **A name the parser does not know costs that name and a log line, never the
  whole file.**

Changes are read at startup — restart `rhyven` to apply them.

### `bar.toml` — what the bar shows and how it sits

```toml
[bar]
left   = ["workspaces", "processor", "ram", "temperature", "tray"]
center = ["control-center", ["clock"], "power-profile"]
right  = ["throughput", ["wifi", "bluetooth", "sound"], "battery", "notifications", "date"]

background = false   # true paints the bar's own ground instead of floating islands
rounded    = 12      # corner radius in pixels; the default is a capsule

[bar.margin]
top = 9
bottom = 3

[bar.spacing]
plate  = 6           # the seam between plates
module = 12          # between modules sharing one plate
```

- **A module no lane names is not built** — that is how you remove one, and the
  sampler behind it stops running too.
- **A nested list is one plate** under everything it holds. A lane written flat
  lets the shell decide where the plates fall.
- **`bare`** names the modules nothing is drawn under. Writing it *replaces* the
  default (`tray`, `control-center`, `power-profile`) rather than adding to it.
- **Naming hardware you do not have is not an error.** The same file works on
  the desktop and the laptop.
- `[bar.margin]`, `[bar.padding]` and `[bar.spacing]` each take independent
  sides or measures, every one bounded to `0..=64`.

Full reference: [docs/USAGE.md](docs/USAGE.md#the-bar).

### `rhyven.toml` — when the screen locks

```toml
[session]
idle_lock_minutes   = 10   # 0 never locks on idle; the default is 10; the maximum is 1440
lock_before_suspend = true # holds a logind delay inhibitor until the screen is covered
```

Idle locking uses `ext-idle-notify-v1` and asks for the request that **respects
idle inhibitors**, so a film holding one keeps the screen up. That is why Rhyven
needs no idle daemon of its own.

`lock_before_suspend` releases its hold when the compositor confirms the screen
is covered, or after four seconds — a machine that cannot sleep is a worse
failure than a suspend that beat the lock screen by a frame.

Full reference: [docs/USAGE.md](docs/USAGE.md#locking-the-screen).

---

## Supported compositors, and where this could go

| | Status |
| --- | --- |
| **Hyprland on Arch Linux** | Supported. Developed and used here |
| Other distributions | Untested. Nothing in Rhyven is Arch-specific, but nobody has checked |
| Other wlroots compositors (Sway, river, Wayfire) | Not supported yet. They implement `zwlr_layer_shell_v1`, so the bar and overlays are plausible; the workspace module talks to Hyprland's own IPC and would need a backend of its own |
| niri, KDE, GNOME | Further out. `zwlr_layer_shell_v1` is not universal |

The compositor-specific surface is smaller than it looks: `zwlr_layer_shell_v1`
and `ext-session-lock-v1` are standard protocols, and the only genuinely
Hyprland-bound pieces are the workspace module, the window title, and the
optional focus grab.

**If this project finds support, that is where it goes** — a compositor backend
behind a narrow interface, so `workspaces` and `window-title` can be answered by
something other than Hyprland's socket. Longer term, the goal stated at the top:
fewer system libraries, not more.

Issues and pull requests are welcome, and reports from other distributions are
especially useful — right now "it works on Arch" is the whole of what is known.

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
