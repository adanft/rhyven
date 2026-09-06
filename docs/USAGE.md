# Using Rhyven

Rhyven is a Wayland shell client: a status bar, a notification server, a
launcher, a control center, a lock screen and the overlays around them. It runs
inside a compositor somebody else wrote, and it starts when you start it.

This page is for running and configuring it. For changing its source, see
[DEVELOPING.md](DEVELOPING.md).

---

## Contents

- [Requirements](#requirements)
- [Building and installing](#building-and-installing)
- [The PAM stack](#the-pam-stack)
- [Starting it](#starting-it)
- [Commands](#commands)
- [Configuration files](#configuration-files)
- [The bar](#the-bar)
  - [Lanes and modules](#lanes-and-modules)
  - [The eighteen modules](#the-eighteen-modules)
  - [Plates and groups](#plates-and-groups)
  - [`bare`: what carries no plate](#bare-what-carries-no-plate)
  - [Shape: ground, corners, margin, padding](#shape-ground-corners-margin-padding)
  - [Spacing](#spacing)
  - [What you get with no file](#what-you-get-with-no-file)
- [Using the bar](#using-the-bar)
- [Locking the screen](#locking-the-screen)
- [Themes](#themes)
- [Wallpaper](#wallpaper)
- [Notifications](#notifications)
- [Screenshots](#screenshots)
- [Where Rhyven keeps things](#where-rhyven-keeps-things)
- [When something is missing](#when-something-is-missing)

---

## Requirements

A Wayland session whose compositor implements two protocols:

| Protocol | What needs it | If it is absent |
| --- | --- | --- |
| `zwlr_layer_shell_v1` | The bar and every overlay | Rhyven reports it and stops |
| `ext-session-lock-v1` | `rhyven lock` | The lock reports it and covers nothing |

Hyprland provides both, and is the compositor Rhyven is developed against.
Neither protocol has a substitute here. A layer surface stretched over the
outputs is a picture of a lock screen, not one — the compositor neither blanks
behind it nor keeps it up if the client dies.

System libraries, all reached through hand-written FFI:

```sh
pkg-config --modversion wayland-client wayland-egl egl glesv2 pango pangocairo \
  cairo xkbcommon glib-2.0 gio-2.0 gobject-2.0 librsvg-2.0 libpng libturbojpeg \
  libwebp wireplumber-0.5 pam polkit-agent-1 polkit-gobject-1
```

Fontconfig and FreeType are reached underneath Pango rather than declared.

The libraries above are eagerly linked, including both polkit libraries. Missing
DSOs prevent the binary from loading for any command; they are not feature-local
runtime service failures. The optional `rhyven auth-agent` command runs independently
from the resident service and existing overlays. It is not installed as an autostart
service and does not change policy or the lock's PAM stack. See
[Native authentication agent](authentication-backend.md) for input controls, supported
display limits, and unverified live-authentication behavior.

**Optional at runtime.** Each of these degrades exactly one feature and nothing
else:

| Missing | Cost |
| --- | --- |
| `wp_viewporter`, `wp_fractional_scale_v1` | Overlays and the lock fall back to integer scaling |
| `wl_data_device_manager` | No Ctrl+C / Ctrl+X / Ctrl+V in text fields |
| `ext_idle_notifier_v1` | No idle locking; every other lock trigger still works |
| `hyprland_focus_grab_manager_v1` | Overlays lose the focus grab |
| logind | Every lock trigger except `rhyven lock` itself |

Screenshots shell out to `grim`, `slurp`, `hyprctl` and `wl-copy`.

---

## Building and installing

```sh
./install.sh
```

It builds a release, then installs two files with `sudo`:

| | Mode | |
| --- | --- | --- |
| `/usr/local/bin/rhyven` | `755` | The binary |
| `/etc/pam.d/rhyven` | `644`, root-owned | The PAM stack |

Both are replaced whole on every run, so re-running it is how you upgrade.
Nothing else is touched — no unit files, no autostart, no dotfile writing. What
starts Rhyven is your business.

To build without installing:

```sh
cargo build --release        # the binary lands in target/release/rhyven
```

---

## The PAM stack

The lock screen authenticates through PAM, and `install.sh` places the stack it
asks for. To put it there by hand:

```sh
sudo install -m 644 -o root -g root pam/rhyven /etc/pam.d/rhyven
```

The shipped stack is one line, `auth include login` — it defers to whatever
your distribution already decided a login is. If `/etc/pam.d/rhyven` is absent
the lock asks the `login` stack directly and writes the fallback to its log, so
a missing file costs you a log line rather than a locked-out session.

> The owner and mode above are not decoration. A file in `/etc/pam.d` that the
> logged-in user can edit is precisely the door a lock screen exists to close,
> which is why `install.sh` states both rather than leaving them to a umask.

---

## Starting it

The resident service is one process, started once:

```sh
rhyven
```

It owns everything that has to be there when nobody asked for it — the bar, the
notification server, the wallpaper, the tray watcher, the Bluetooth pairing
agent, and the supervisor that starts the lock. Rhyven ships no systemd unit
and no autostart file. Under Hyprland, put it in your config:

```lua
hl.on("hyprland.start", function()
	hl.exec_cmd("rhyven")
end)
```

Everything else is a short-lived process, one per invocation, that exits when
dismissed. Five of them have no other way in and are worth a key:

```lua
hl.bind("SUPER + D", hl.dsp.exec_cmd("rhyven launcher"))
hl.bind("SUPER + B", hl.dsp.exec_cmd("rhyven wallpaper"))
hl.bind("SUPER + T", hl.dsp.exec_cmd("rhyven theme"))
hl.bind("Print", hl.dsp.exec_cmd("rhyven screenshot"))
hl.bind("SUPER + X", hl.dsp.exec_cmd("rhyven powermenu"))
```

The rest need no binding. The control center, the notification center and tray
menus open from the bar, and the lock screen arrives on its own — every one of
them still has a command, listed below, if you want a key for it anyway.

---

## Commands

```text
rhyven                       The resident service: bar, notifications, wallpaper
rhyven launcher              Application launcher
rhyven controlcenter [X] [CARD]  Quick controls, optionally opened on one card
rhyven screenshot            Screenshot options
rhyven wallpaper             Wallpaper gallery
rhyven powermenu             Session and power actions
rhyven lock                  Cover the session until the password opens it
rhyven notifications         Open the resident notification center
rhyven theme                 The theme chooser
rhyven theme list            List theme keys, one per line
rhyven theme NAME            Select a theme
rhyven traymenu SVC PATH [X Y]   A tray item's own menu
```

`CARD` for `controlcenter` is one of `sound`, `microphone`, `wifi`, `ethernet`,
`bluetooth`, `brightness`; it opens the panel compact on that one card. `X` is
the screen x-coordinate to center on.

Overlays are acquired through a per-command control slot, and there is one
slot. Running an overlay that is already open **dismisses it** — the second
process asks the first to close and then exits, so `rhyven launcher` bound to a
key is a toggle rather than a way to stack four launchers.

`traymenu` carries an identity as well as a slot, so a second press on the same
icon closes its menu while a press on a different icon hands the slot over.

`rhyven lock` on a session that already has a lock exits without disturbing it.
A lock another process can dismiss is not a lock.

---

## Configuration files

Both files live in `$XDG_CONFIG_HOME/rhyven/` (`~/.config/rhyven/` when that
variable is unset), and both are optional.

| File | What it decides |
| --- | --- |
| `bar.toml` | What the bar shows and how it sits |
| `rhyven.toml` | When the screen locks |
| `themes.json` | A theme catalogue of your own, read alongside the built-ins |
| `theme` | The selected theme key — written by `rhyven theme`, not by hand |

Both TOML files are read by a bounded subset of TOML written by hand, because
this project ships no third-party Rust crates. Two rules follow from that, and
they are the same rules for both files:

- **An absent file is this shell's own answer.** Not an error, not a warning.
- **A name the parser does not know costs that name and a log line, never the
  whole file.** A refused file would lose every choice you made and look
  exactly like being ignored.

Changes are read at startup. Restart `rhyven` to apply them.

---

## The bar

### Lanes and modules

`bar.toml` holds one `[bar]` table with three lanes:

```toml
[bar]
left   = ["workspaces", "processor", "ram", "temperature", "tray"]
center = ["control-center", ["clock"], "power-profile"]
right  = ["throughput", "wifi", "bluetooth", "sound", "battery", "notifications", "date"]
```

Order and presence are yours. What a module *says* is not configurable — there
is no format string, and that is deliberate.

Three things follow from a lane being a list:

- **A module no lane names is not built.** That is how you remove one, and it
  costs nothing at runtime: the samplers ask whether a lane names a module
  before spending their tick, so a bar whose file dropped `throughput` is not
  quietly repainting for a number nobody can see.
- **Naming hardware you do not have is not an error.** A desktop with `battery`
  in its file shows no battery, and the same file works on the laptop it was
  written for.
- **Whatever a lane puts last is that lane's anchor and is always drawn.** When
  a bar runs out of room the anchor survives. The file chooses what that is.

The center lane is centered on the *bar*, not on the room its neighbours left
over, and what is centered is the whole lane rather than one plate inside it.

### The eighteen modules

| Name | What it shows |
| --- | --- |
| `processor` | Processor load |
| `ram` | Memory in use |
| `temperature` | Processor temperature, from a sensor it finds itself |
| `throughput` | Bytes moving in either direction. Named for the reading, not the subject — `network` beside `wifi` reads as a second wireless indicator |
| `wifi` | Wireless link and signal |
| `bluetooth` | Bluetooth radio and connection |
| `sound` | Output volume |
| `microphone` | Input volume |
| `backlight` | Screen brightness |
| `battery` | Charge and charging state |
| `clock` | The time |
| `date` | The date, in your locale |
| `workspaces` | Workspace pills |
| `window-title` | The focused window's name |
| `notifications` | The bell, and whether do-not-disturb is on |
| `tray` | StatusNotifier items other applications published |
| `control-center` | A mark that opens the control center |
| `power-profile` | The active power profile |

Three of them are shaped differently from the rest, and it is worth knowing
which:

**`workspaces`** answers to the room its lane leaves it, showing fewer pills
rather than none, and keeps a plate no other module may share. The pills are a
capsule of their own and a size down from everything else.

**`window-title`** shows the focused window's title beside a mark drawn a size
up in the theme's informational tone. Its words stay reading-sized at prose
weight — the one prose-weight text on the row. It is cut with an ellipsis past
sixty characters, because its reading is the one a third party writes. It
disappears entirely while focus rests on no window, and follows in-place
renames only for the window actually holding focus.

**`tray`** holds however many icons other applications registered, and its
icons are somebody else's artwork. They sit half a module gap apart rather than
a whole one.

### Plates and groups

A **plate** is the rounded ground a module or a run of modules is drawn on.

A lane written flat gives each entry its own island, and Rhyven decides where
the plates fall — a person who wrote no brackets has not asked to decide it.

A **nested list is one plate under everything it holds**:

```toml
right = ["throughput", ["wifi", "bluetooth", "sound"], "battery", "date"]
```

That is four islands, of which the second holds three modules sharing one
ground.

The relations between them stay Rhyven's own: a plate holding exactly one
module keeps six less padding than a run's, floored at nothing, and the pills'
plate two less.

### `bare`: what carries no plate

`bare` is a list of its own, naming the modules nothing is drawn under wherever
they sit:

```toml
bare = ["tray", "power-profile", "control-center"]
```

Naming it **replaces** Rhyven's own answer rather than adding to it, the way
naming a lane replaces that lane. So `bare = []` plates everything.

With no `bare` in the file you get the three above: the tray, whose icons are
somebody else's artwork, and the two marks the row draws a size up — neither of
which is a reading.

`bare` styles modules; it does not seat them. A name that appears only there is
still a module nothing draws.

### Shape: ground, corners, margin, padding

```toml
[bar]
background = true    # paint the bar's own ground; default false
rounded    = 12      # corner radius in pixels; default is a capsule

[bar.margin]
top = 9
bottom = 3
left = 6
right = 6

[bar.padding]
left = 8
right = 8
```

**`background`** decides whether the bar is a strip or a row of floating
islands.

- `false` (the default) is islands on whatever is behind them — the wallpaper
  shows through between modules.
- `true` paints the bar's own plate in the theme's floor and moves every module
  plate one rung up to `surface`, so the groups your file spells out stay
  legible on it.

A ground costs the bar no height: it is the row it holds, painted under it, at
the same height. The row is not held in from it either — the plate at each end
begins and ends exactly where the ground does, so the two read as one shape in
two tones.

**`rounded`** is a number of pixels and nothing else. It is clamped to half the
height it turns, so anything past that is a capsule — which is why there is no
word for one. It turns the bar's own plate and every plate on it alike. The
workspace pills keep their own capsule, being a size down and a shape of their
own.

**`[bar.margin]`** is outside the bar's own box; **`[bar.padding]`** is inside
it, holding the row in from its edge. Each names `top`, `bottom`, `left`,
`right`, each in logical pixels, each independent, each bounded to `0..=64`. A
value outside that range is refused with a log line rather than clamped
silently, because a number that far out is a typo and you should be told.

A padding side nobody names is **nothing** — the bar has never had air inside
it for a shell answer to exist. A margin side nobody names takes Rhyven's own,
and that answer depends on `background`:

| | top | bottom | left | right |
| --- | --- | --- | --- | --- |
| Islands (`background = false`) | 9 | 3 | 6 | 6 |
| Ground (`background = true`) | 6 | 6 | 6 | 6 |

Either is a 30-pixel row in a 42-pixel bar. `background` may be written after
`[bar.margin]` and still decide the default, because a side answered as it was
read would be answering half the file.

The bar's height is derived from those margins rather than declared, and **the
room it reserves is the room it takes**. A floating bar's margin is the
wallpaper it floats on, not a strip a window may reach into.

### Spacing

Every measure separates a *pair*, so no measure ever puts air where there is
only one thing.

```toml
[bar.spacing]
plate   = 6    # the seam between plates
module  = 12   # between modules sharing one plate
reading = 6    # between a mark and its text
padding = 18   # inside a plate
pills   = 4    # between workspace pills
```

Each is bounded to `0..=64` and each is independent.

The rule about pairs is load-bearing: a mark-only module has no reading gap, a
mark that is not drawn holds no slot open, and a reading that measures nothing
is not a side either. A plate hugs exactly what is on it — the two pixels of
clipping insurance a measured reading carries ride in its paint box, never in
the stored width, so the words end where the module does.

### What you get with no file

```toml
[bar]
left   = ["workspaces", "processor", "ram", "temperature", "tray"]
center = ["control-center", "clock", "power-profile"]
right  = ["throughput", "wifi", "bluetooth", "sound", "backlight",
          "battery", "microphone", "notifications", "date"]
bare   = ["tray", "control-center", "power-profile"]
background = false
rounded    = 15          # a capsule on a 30-pixel row
```

The split follows what a module *is*: the left cluster reports on this
machine's own load, the right on everything it talks to — devices, links, and
the notifications they produce.

Written flat like that, Rhyven's own rule for where plates fall puts the date
and the clock on islands of their own and seats the notification indicator with
the readings, so the right lane ends `…, microphone, notifications` on one
plate and `date` alone at the edge.

The file is capped at 64 entries.

---

## Using the bar

The two buttons mean different things, and the split is consistent across every
module:

**Left press — "open the place this is adjusted."**

| Module | Opens |
| --- | --- |
| `control-center` | The whole panel. It names no one control, so it opens all of them |
| `wifi` | The control center on its Wi-Fi card |
| `bluetooth` | on its Bluetooth card |
| `sound` | on its output card |
| `microphone` | on its input card |
| `backlight` | on its brightness card |
| `notifications` | The notification center |
| `tray` | Sends the press back to the application that published the item |
| `power-profile` | Nothing — it steps to the next profile in place. A three-state switch opens nothing |
| `processor`, `ram`, `temperature`, `throughput`, `date`, `clock`, `battery`, `window-title` | Nothing. These are facts rather than settings, and a panel opened from one would have nothing in it about the thing you pressed |
| `workspaces` | A pill activates its workspace |

**Right press — "act here."** It never raises a panel:

| Module | Does |
| --- | --- |
| `sound` | Mutes / unmutes the output |
| `microphone` | Mutes / unmutes the input |
| `wifi` | Flips the wireless radio |
| `bluetooth` | Flips the Bluetooth radio |
| `notifications` | Toggles do-not-disturb |

**Wheel** over `sound`, `microphone` and `backlight` moves that level one step
per notch.

Every surface a bar module opens — the control center, the tray menu, the
notification center — hangs the same hairline under the bar's own end, and the
bar is what tells them where that end is. A notification center opened by
pressing the bell hangs under that module and is clamped to its screen. One
opened by `rhyven notifications` has no module behind it and keeps the corner,
as the toast column always does.

---

## Locking the screen

`rhyven lock` covers every output with `ext-session-lock-v1` until your account
password opens it. Each output shows it at its own size, and there is one
password between them.

On screen: the wallpaper Rhyven last applied under a scrim in the theme's
floor, the keyboard layout's name in one corner and the clock with its locale's
long date in the other, and down the middle the portrait, the field, and one
line saying what the checker said.

**Four things can ask for it:**

1. `rhyven lock`.
2. `loginctl lock-session` — which is what Rhyven's own power menu runs.
3. The machine going to sleep.
4. The seat going quiet.

The last three arrive at the resident service, which starts `rhyven lock` as a
child of its own. That is not an arrangement of convenience: a lock forks its
password checker *before* touching Wayland, and a runtime already holding a
display, a GPU context and worker threads can no longer fork safely.

`SetLockedHint` tells the rest of the session which it is.

**An `Unlock` request from logind is deliberately not honoured.** The only
thing that opens this lock screen is the password.

Without logind, triggers 2 through 4 do not exist and the command still works —
the same feature-local bargain every other daemon here is held to.

Idle locking uses `ext-idle-notify-v1`, and Rhyven asks for the request that
**respects idle inhibitors**, so a film holding one keeps the screen up. This
is why Rhyven needs no idle daemon of its own.

### `rhyven.toml`

```toml
[session]
idle_lock_minutes = 10     # 0 never locks on idle; the default is 10; max is 1440
lock_before_suspend = true # the default
```

`idle_lock_minutes = 0` means never, and it is implemented as the *absence* of
a notification rather than one with a small number in it — the protocol reads a
zero timeout as *notify as soon as the seat is inactive*, which is the opposite
of not wanting to be notified.

The bound is a full day. Past it the value is refused with a log line, because
a number that large is a typo — somebody meant minutes and wrote seconds — and
a lock screen that never appears is exactly what you will not notice until it
matters.

`lock_before_suspend = true` makes the service hold a logind `delay` inhibitor
and give the lock child a pipe to answer on. The hold is released when the
compositor confirms the screen is covered, **or after four seconds**, because a
machine that cannot sleep is a worse failure than a suspend that beat the lock
screen by a frame.

The file is capped at 4 KiB, read before parsing, so a replaced file is refused
whole rather than half-read.

---

## Themes

```sh
rhyven theme            # the chooser
rhyven theme list       # keys, one per line
rhyven theme rose-pine  # select one
```

Thirteen palettes ship built in:

`catppuccin`, `rose-pine`, `ayu-dark`, `aura`, `hack-the-box`, `aurora-x`,
`palenight`, `one-dark`, `kanagawa-wave`, `kanagawa-dragon`,
`catppuccin-latte`, `atom-one-light`, `kanagawa-lotus`.

The three light ones sit together at the end.

The selection persists as a key in `$XDG_CONFIG_HOME/rhyven/theme` — beside the
configuration rather than in the state directory, because a chosen theme is
something you would want back when you restore your dotfiles.

A catalogue of your own in `themes.json` is read alongside the built-ins. A
theme in it that Rhyven cannot use is named individually in the log rather than
counted, so a theme you wrote and cannot find tells you why. A stored key that
is no longer in any catalogue is not an error — it is a theme that was removed.

---

## Wallpaper

```sh
rhyven wallpaper
```

A gallery over `~/Wallpapers` (`$RHYVEN_WALLPAPERS_DIR` overrides the
directory). The resident service paints the selection on a `background`-layer
surface, and the lock screen uses the same image under its scrim.

Previews persist only bounded RGBA thumbnails in
`$XDG_CACHE_HOME/rhyven/wallpaper-thumbnails`, with a validated `$HOME/.cache`
fallback. Source images are never cached, stale or invalid entries are
discarded, and the cache is capped at 16 MiB.

---

## Notifications

The resident service is a freedesktop `org.freedesktop.Notifications` server:
toasts with expansion and departure animation, a notification center,
do-not-disturb, body markup with link extraction, and actions.

Toasts appear on every monitor. A queued notification's expiry does not start
until it is actually shown, and any hover pauses the countdown — not just a
hover on its buttons.

History is bounded and persists under `$XDG_STATE_HOME/rhyven/notifications`.

Open the center with `rhyven notifications`, or by pressing the `notifications`
module. Right-press that module to toggle do-not-disturb.

Inline reply is not implemented. `GetCapabilities` advertises only what is
supported end to end.

---

## Where Rhyven keeps things

```text
$XDG_CONFIG_HOME/rhyven/
  bar.toml                    the bar's arrangement and shape
  rhyven.toml                 when the screen locks
  themes.json                 your own theme catalogue
  theme                       the selected theme key

$XDG_STATE_HOME/rhyven/
  notifications               bounded persistent history

$XDG_CACHE_HOME/rhyven/
  wallpaper-thumbnails        bounded RGBA previews, capped at 16 MiB

/etc/pam.d/rhyven             the stack the lock screen asks
```

---

## When something is missing

**Check the libraries first.** Before debugging a startup or graphics failure,
confirm the session actually exposes what Rhyven links against — run the
`pkg-config` line from [Requirements](#requirements). A missing library is a
much more common cause than a bug.

**Raise the log level:**

```sh
RHYVEN_LOG_LEVEL=debug rhyven
```

**Common shapes of failure:**

| Symptom | Likely cause |
| --- | --- |
| Nothing appears at all | The compositor has no `zwlr_layer_shell_v1` |
| `rhyven lock` covers nothing | The compositor has no `ext-session-lock-v1` |
| The lock rejects a correct password | `/etc/pam.d/rhyven` is missing or wrong — check the log for the `login` fallback line |
| A module named in `bar.toml` does not appear | Either the name is misspelled (the log names it) or the hardware is absent |
| The whole `bar.toml` seems ignored | It is not — check the log. A file is never refused whole for one bad name |
| Screenshots do nothing | `grim`, `slurp`, `hyprctl` or `wl-copy` is not installed |
| No sound controls | `wireplumber-0.5` is absent, or the session has no PipeWire |
| No lock on idle, no lock on suspend | logind or `ext_idle_notifier_v1` is absent |

**One probe worth knowing:** `RHYVEN_TIMING_IMAGE=<path>` makes the icon
decoder emit bounded timing records for that image to stderr — event names,
counts and microsecond durations, never image content.
