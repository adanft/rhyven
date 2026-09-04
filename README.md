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

> **The lock screen has not yet been exercised against a live compositor.**
> Every claim here is backed by the source and by 2,244 tests, and the lock's
> Wayland lifecycle is covered only by unit tests over its pure decisions. Keep
> a TTY reachable the first time you run it.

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

What that pulls in, in case you already have some of it:

| | |
| --- | --- |
| `hyprland` | The compositor |
| `wayland libglvnd pango cairo libxkbcommon glib2 librsvg libpng libjpeg-turbo libwebp libwireplumber pam` | The libraries Rhyven links against. `libglvnd` is what provides EGL and GLESv2; `glib2` provides all three of GLib, GIO and GObject |
| `pipewire wireplumber` | What the volume controls talk to |
| `grim slurp wl-clipboard` | Used only by screenshots |

**Optional at runtime.** Each of these degrades exactly one feature and nothing
else — a missing one is never a startup failure:

| Missing | Cost |
| --- | --- |
| `wp_viewporter`, `wp_fractional_scale_v1` | Overlays fall back to integer scaling |
| `wl_data_device_manager` | No copy/paste in text fields |
| `ext_idle_notifier_v1` | No idle locking |
| `hyprland_focus_grab_manager_v1` | Overlays lose the focus grab |
| logind | Every lock trigger except `rhyven lock` itself |

---

## Install

There is no prebuilt package yet — a binary release is planned, and when it
arrives this section becomes one download. Until then Rhyven is built from
source, which needs a toolchain:

```sh
sudo pacman -S rust gcc binutils pkgconf
```

Then:

```sh
git clone https://github.com/adanft/rhyven.git
cd rhyven
./install.sh
```

`install.sh` compiles a release build and installs the binary to
`/usr/local/bin/rhyven`. It does nothing else — no unit files, no autostart, no
config written behind your back. Compiling takes a few minutes the first time
and there is nothing to configure before it.

Then install the PAM stack the lock screen asks for:

```sh
sudo install -m 644 pam/rhyven /etc/pam.d/rhyven
```

That file is one line, `auth include login` — it defers to whatever your
distribution already decided a login is. Without it the lock screen falls back
to the `login` stack directly and says so in its log, so a missing file costs
you a log line rather than a locked-out session.

> Never leave `/etc/pam.d/rhyven` writable by your own user. A file there that
> anyone can edit is precisely the door a lock screen exists to close.

---

## Building it yourself

`install.sh` already does this for you. This section is for building without
installing, or for working on the source.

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

Then bind the things you open deliberately:

```lua
local main_mod = "SUPER"

hl.bind(main_mod .. " + SPACE",     hl.dsp.exec_cmd("rhyven launcher"))
hl.bind(main_mod .. " + L",         hl.dsp.exec_cmd("rhyven lock"))
hl.bind(main_mod .. " + N",         hl.dsp.exec_cmd("rhyven notifications"))
hl.bind(main_mod .. " + C",         hl.dsp.exec_cmd("rhyven controlcenter"))
hl.bind(main_mod .. " + W",         hl.dsp.exec_cmd("rhyven wallpaper"))
hl.bind(main_mod .. " + T",         hl.dsp.exec_cmd("rhyven theme"))
hl.bind(main_mod .. " + SHIFT + S", hl.dsp.exec_cmd("rhyven screenshot"))
hl.bind(main_mod .. " + SHIFT + E", hl.dsp.exec_cmd("rhyven powermenu"))
```

Each of those is a **toggle**: running one while it is already open dismisses
it, because there is one control slot per command.

### Sharing the theme with Hyprland

Rhyven draws its own surfaces, but window borders belong to the compositor. On
every theme change it writes `~/.config/hypr/rhyven-theme.conf` and asks
Hyprland to reload, so the whole desktop follows whichever palette is selected.

That file is **hyprlang**, not Lua — it has to be, because `hyprlock` can only
source hyprlang and both programs should take their colours from the same
place. From a Lua config you read it back rather than sourcing it:

```lua
local function read_theme()
	local theme = {}
	local file = io.open(os.getenv("HOME") .. "/.config/hypr/rhyven-theme.conf", "r")
	if not file then
		return theme
	end
	for line in file:lines() do
		local name, value = line:match("^%s*%$([%w_]+)%s*=%s*(.-)%s*$")
		if name then
			theme[name] = value
		end
	end
	file:close()
	return theme
end

local theme = read_theme()

-- A missing file should cost the theme, not the borders. The empty check is not
-- redundant: in Lua an empty string is truthy, so `theme[name] or fallback`
-- would hand Hyprland a blank colour instead of the fallback.
local function color(name, fallback)
	local value = theme[name]
	if value == nil or value == "" then
		return fallback
	end
	return value
end

hl.config({
	general = {
		col = {
			active_border   = color("primary", "rgb(cba6f7)"),
			inactive_border = color("outline", "rgb(6c7086)"),
		},
	},
})
```

The file is rewritten whole on every change and carries a header saying so —
put nothing of your own in it. Names are roles rather than pigments, so a config
reading `$primary` keeps meaning the same thing when the theme changes under it:

```
$primary  $secondary  $accent  $warning  $error  $outline
$shadow  $surface  $surfaceRaised  $on_surface  $on_surfaceMuted
$surfaceVeil                      half-transparent $surface, for overlays
```

Each also exists as `$nameHex` with the bare digits and no `rgb()` wrapper,
because Hyprland does not accept the wrapped form everywhere a colour is
allowed.

`hyprlock` sources the file directly, since it is hyprlang already:

```ini
source = ~/.config/hypr/rhyven-theme.conf
```

---

## Features

Every command below can be bound in `hyprland.lua` exactly as shown.

### Status bar

Always on, one bar per output, part of the resident service. Three lanes and 18
named modules: `processor`, `ram`, `temperature`, `throughput`, `wifi`,
`bluetooth`, `sound`, `microphone`, `backlight`, `battery`, `clock`, `date`,
`workspaces`, `window-title`, `notifications`, `tray`, `control-center`,
`power-profile`.

The two mouse buttons mean different things, consistently:

- **Left press — open the place this is adjusted.** `wifi`, `bluetooth`,
  `sound`, `microphone` and `backlight` open the control centre *on their own
  card*. `notifications` opens the notification centre. `power-profile` steps to
  the next profile in place, because a three-state switch opens nothing.
  Readings like `processor` or `date` do nothing — they are facts, not settings.
- **Right press — act here, without raising a panel.** Mute output, mute input,
  flip the Wi-Fi radio, flip the Bluetooth radio, toggle do-not-disturb.
- **Wheel** over `sound`, `microphone` or `backlight` moves that level one step
  per notch.

### Notifications

```lua
hl.bind("SUPER + N", hl.dsp.exec_cmd("rhyven notifications"))
```

A freedesktop `org.freedesktop.Notifications` server in the resident service:
toasts on every monitor with expansion and departure animation, a notification
centre, do-not-disturb, body markup with link extraction, and actions. History
is bounded and persists across restarts.

A toast's expiry does not start until it is actually shown, and any hover pauses
the countdown — not just a hover on its buttons. Inline reply is not
implemented, and `GetCapabilities` advertises only what works end to end.

### Application launcher

```lua
hl.bind("SUPER + SPACE", hl.dsp.exec_cmd("rhyven launcher"))
```

Over XDG desktop entries, with icon-theme tiles. Escape or an outside click
dismisses it.

### Control centre

```lua
hl.bind("SUPER + C", hl.dsp.exec_cmd("rhyven controlcenter"))
hl.bind("SUPER + C", hl.dsp.exec_cmd("rhyven controlcenter 900 wifi"))  -- centred at x=900, on one card
```

Output and input volume with per-application streams, device switching,
brightness, Wi-Fi with PSK *and* enterprise secret prompts, wired profiles, and
Bluetooth. The optional second argument is one of `sound`, `microphone`, `wifi`,
`ethernet`, `bluetooth`, `brightness`, and opens the panel compact on that card.

### Lock screen

```lua
hl.bind("SUPER + L", hl.dsp.exec_cmd("rhyven lock"))
```

Built on `ext-session-lock-v1`: one surface per output, the wallpaper under a
scrim, the clock with its locale's long date, the keyboard layout, and a
password field. One password between every screen.

Authentication runs in a child process forked **before** this process connects
to Wayland, so the process that draws never runs a PAM module. The password
lives in one locked, undumpable page that is zeroed by hand, and never in a
`String`.

Four things can ask for it: this command, `loginctl lock-session` (which is what
the power menu runs), the machine going to sleep, and the seat going quiet.
A `Unlock` request from logind is deliberately ignored — the only thing that
opens this lock screen is the password.

### Screenshots

```lua
hl.bind("SUPER + SHIFT + S", hl.dsp.exec_cmd("rhyven screenshot"))
```

Area, window, monitor or everything, with delay and cursor options.

### Wallpaper

```lua
hl.bind("SUPER + W", hl.dsp.exec_cmd("rhyven wallpaper"))
```

A gallery over `~/Wallpapers`. The resident service paints the selection, and
the lock screen uses the same image under its scrim.

### Themes

```sh
rhyven theme          # the chooser
rhyven theme list     # keys, one per line
rhyven theme rose-pine
```

Thirteen palettes ship built in: `catppuccin`, `rose-pine`, `ayu-dark`, `aura`,
`hack-the-box`, `aurora-x`, `palenight`, `one-dark`, `kanagawa-wave`,
`kanagawa-dragon`, `catppuccin-latte`, `atom-one-light`, `kanagawa-lotus`.
Selecting one also rewrites the Hyprland variable file described above.

### Power menu and tray

```lua
hl.bind("SUPER + SHIFT + E", hl.dsp.exec_cmd("rhyven powermenu"))
```

Session and power actions. The tray is a StatusNotifier watcher and host in the
resident service — tray items get their own menus, and a BlueZ pairing agent
answers a device asking to be trusted.

---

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

**Inspiration**

- **[Noctalia](https://github.com/noctalia-dev/noctalia)** (MIT) — the largest
  influence by far.
- **[DankMaterialShell](https://github.com/AvengeMedia/DankMaterialShell)** — a
  Quickshell and Go desktop shell for Wayland compositors.
- **[myrk](https://github.com/adanft/myrk)** — the author's own Quickshell
  shell, where several of these ideas were tried first.

**Lock screen**

- **[swaylock](https://github.com/swaywm/swaylock)** — the screen locker for
  wlroots compositors. It forks its password checker before connecting to
  anything and keeps it on two pipes, so the process that draws never loads a
  PAM module.

Individual borrowings are attributed at each site in the source.

---

## License

MIT. See [LICENSE](LICENSE).
