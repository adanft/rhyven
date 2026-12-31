# Using Rhyven

Rhyven runs inside your Hyprland session. Start `rhyven` once for the bar,
notifications, wallpaper, tray and Bluetooth pairing. Open the other features
with the bar or the commands below.

For installation, see the [README](../README.md#install).

---

## Requirements

Hyprland on Arch Linux is the current target, not a compatibility guarantee for
other compositors. The examples below use Hyprland's Lua configuration.

| Required protocol | Used by | Without it |
| --- | --- | --- |
| `zwlr_layer_shell_v1` | Bar, wallpaper, overlays and polkit dialog | Those surfaces are unavailable |
| `ext-session-lock-v1` | Lock screen | The command reports the problem and covers nothing |

The lock does not fall back to a layer-shell picture of a lock screen.

These linked libraries are required for **every command**, even when a related
feature is unused. With development metadata installed, check them with:

```sh
pkg-config --modversion wayland-client wayland-egl egl glesv2 pango pangocairo \
  cairo xkbcommon glib-2.0 gio-2.0 gobject-2.0 librsvg-2.0 libpng libturbojpeg \
  libwebp wireplumber-0.5 pam polkit-agent-1 polkit-gobject-1
```

Runtime services and helpers are separate from those library requirements:

| Service or helper | Used for |
| --- | --- |
| Session D-Bus | Notifications, tray and communication with the resident service |
| PipeWire and WirePlumber | Output/input devices, volume, mute and application audio |
| `pactl` and a PulseAudio-compatible server | Audio fallback when the native WirePlumber session is unavailable |
| NetworkManager and `nmcli` | Wi-Fi, Ethernet, saved profiles and connection prompts |
| BlueZ | Bluetooth radio, devices and pairing |
| `power-profiles-daemon` | Power-saver, balanced and performance profiles |
| A usable `/sys/class/backlight` device | Brightness readings and changes (via logind `SetBrightness`, with direct sysfs write fallback) |
| logind | Session lock/power actions, brightness changes and automatic idle/suspend lock supervision |
| Hyprland IPC sockets | Workspaces, window title, theme reload, active-window capture and log-out dispatch |
| `grim`, `slurp`, `wl-copy` | Screenshots; helpers needed depend on capture target |
| Polkit authority | Optional `rhyven polkit` authentication agent |
| AccountsService | Optional account names and portraits |
| `xdg-open` | Opening notification links |

Unavailable services disable or limit their own controls. Do not start a second
notification server alongside Rhyven if you want Rhyven to receive notifications.
The polkit agent does not replace an already registered agent.

Optional Wayland support:

- `wp_fractional_scale_manager_v1` **and** `wp_viewporter` enable fractional
  scaling for overlays and the lock; without the pair they use integer scaling.
- `wl_data_device_manager` enables clipboard editing in ordinary text fields.
  Authentication fields have separate restrictions.
- `ext_idle_notifier_v1` enables idle locking, respecting idle inhibitors.
- `hyprland_focus_grab_manager_v1` provides overlay focus-grab dismissal.

### Fonts and icons

Install **Symbols Nerd Font** for icon glyphs and **Noto Color Emoji** for emoji.
By default, UI text uses the system `sans-serif` fallback with Symbols Nerd Font for
icon glyphs, and Pango resolves emoji runs through the system `emoji` family. You can
override the UI font family under `[appearance]` in `rhyven.toml` or from the **General**
tab in `rhyven settings`; Symbols Nerd Font, `sans-serif`, and Pango's automatic emoji
fallback always remain active so icons, digits, and emoji keep rendering properly. There
is no Rhyven font-size or icon-theme setting.

Application icons follow the GNOME `org.gnome.desktop.interface` / `icon-theme`
setting, then `gtk-icon-theme-name` in the `[Settings]` section of
`~/.config/gtk-3.0/settings.ini` and `~/.config/gtk-4.0/settings.ini`, with theme
inheritance and fallback lookup. These GTK paths are under `HOME`, not redirected
by `XDG_CONFIG_HOME`. Icon data uses the XDG data locations.

---

## Building and installing

The [README installation steps](../README.md#install) cover release downloads and
source builds. In a source checkout, `./install.sh` builds a release and installs
`/usr/local/bin/rhyven` and `/etc/pam.d/rhyven`, and the file manager's desktop entry and
D-Bus service under `/usr/local/share`. It replaces them on upgrades;
it does not install a unit, autostart entry or personal configuration.

### The PAM stack

The shipped `pam/rhyven` contains `auth include login`. To install it manually
from the checkout or extracted release:

```sh
sudo install -m 644 -o root -g root pam/rhyven /etc/pam.d/rhyven
```

Keep this file root-owned and not user-writable. If it is absent, the lock uses
the `login` PAM stack directly and logs the fallback. Authentication still
depends on your system's PAM policy; installing this file does not bypass it.

---

## Starting it

Rhyven has no built-in autostart. Run `rhyven` once, or use the
[Hyprland startup and keybindings](../README.md#start). Avoid starting duplicate
resident services. To apply startup-only configuration, stop the resident process
you started and start it again; re-running bare `rhyven` is not a reload command.

`rhyven polkit` is a separate long-lived process. To start it with the session,
add `hl.exec_cmd("rhyven polkit")` inside the same startup callback, only if you
are choosing it instead of another agent. It does not run automatically with
bare `rhyven`.

## Commands

| Command | Purpose |
| --- | --- |
| `rhyven` | Resident bar, notifications, wallpaper, tray, pairing and lock supervision |
| `rhyven --help`, `-h` | Print usage information and exit |
| `rhyven --version`, `-V` | Print version information and exit |
| `rhyven launcher` | Application launcher |
| `rhyven controlcenter [X [Y]] [TAB]` | Unified control center, optionally anchored at screen coordinates `X` / `Y` on `TAB` |
| `rhyven settings` | Live configuration panel for `bar.toml` and `rhyven.toml`, and for the default applications |
| `rhyven calendar [X Y]` | Calendar panel, optionally anchored at screen coordinates `X Y` |
| `rhyven notifications` | Open the unified control center on the Notifications tab |
| `rhyven wallpaper` | Wallpaper gallery |
| `rhyven files [FOLDER]` | File manager window, on your home folder unless one is named |
| `rhyven screenshot` | Screenshot options |
| `rhyven powermenu` | Lock, suspend, log out, reboot or power off |
| `rhyven lock` | Lock the session directly |
| `rhyven polkit` | Standalone native authentication agent |
| `rhyven theme` | Theme chooser |
| `rhyven theme list` | Print available theme keys |
| `rhyven theme NAME` | Select a theme key |
| `rhyven traymenu SVC PATH [X Y]` | Open a tray item's D-Bus menu; normally invoked by the bar |

`TAB` is `home`, `ethernet`, `wifi`, `bluetooth`, `microphone`, `sound` or
`notifications`. You can omit the coordinates: `rhyven controlcenter wifi` opens
the unified control center directly on the Wi-Fi tab.

Launcher, control center (including `rhyven notifications`), settings, calendar,
wallpaper, screenshot options, power menu and theme chooser are toggles: repeat
the same command to dismiss its open overlay. Escape or an outside click also
closes these panels. A tray menu toggles for the same item and switches when
another item is requested. A second lock command does not unlock an existing
lock; the polkit command is not a toggle.

Diagnostic utility flags are listed under [Troubleshooting](#when-something-is-missing),
not used for normal startup. There is no `--quiet` mode.

---

## Application launcher

Type to filter installed desktop entries by name, generic name, keywords,
description or desktop-file ID. Matching is case-insensitive substring search,
not a shell command runner. Click an application or press Enter to launch it.

- Tab / Shift+Tab switch between the search field and grid.
- Arrow keys navigate the grid; Up/Down can move into it from the field.
- The wheel scrolls rows. Escape or an outside click dismisses the launcher.
- In the field, use Home/End, Shift selection, Ctrl+A, Ctrl+Left/Right and
  Ctrl+Backspace/Delete. Ctrl+C/X/V use the Wayland clipboard when available.
  Compose/dead-key input follows the session keyboard and locale.

Applications come from `applications/` under `$XDG_DATA_HOME` (default
`~/.local/share`) and `$XDG_DATA_DIRS` (default `/usr/local/share:/usr/share`).
The two system locations remain fallbacks. The list is read when the launcher
starts; reopen it after installing or changing desktop entries.

For `Terminal=true` entries, set `TERMINAL` to **one executable**, not a command
with flags, for example `TERMINAL=foot rhyven launcher`. It must be executable
on `PATH` or an executable absolute path. Otherwise Rhyven tries
`xdg-terminal-exec`, then the first installed terminal in `xdg-terminals.list`, which is
where [Settings](#default-applications) keeps the one you choose, then `x-terminal-emulator`, `ghostty`, `kitty`, `alacritty`,
`wezterm`, `foot`, `konsole`, `gnome-terminal`, `ptyxis`, `kgx`, and `xterm`.
Export the variable in the environment that starts the launcher to keep the choice.

---

## Default applications

The Apps tab of `rhyven settings` says what opens web pages, mail links, images, videos,
music, PDF documents, text files and folders, and which terminal is yours. Press one to see
the installed applications that can, and press another to change it. It is saved at once.

The choice is yours on every desktop, not only here: it goes to `~/.config/mimeapps.list`,
which GNOME, KDE, Xfce and the rest share. Choosing for images, videos or music covers every
format of that kind the application says it opens. The terminal goes to
`~/.config/xdg-terminals.list`, which not every program reads.

A desktop can have a list of its own, such as `~/.config/hyprland-mimeapps.list`, that is
read first while you are in it. Rhyven never changes that one: if it decides something other
than what you chose, the top of the panel says which file it is. `TERMINAL` comes before the
chosen terminal in the same way.

---

## Configuration files

User configuration lives in `$XDG_CONFIG_HOME/rhyven/`, default
`~/.config/rhyven/`. All files are optional.

| File | Purpose | When applied |
| --- | --- | --- |
| `bar.toml` | Bar modules, groups and geometry | Live reload via resident watcher (and `rhyven settings`) |
| `rhyven.toml` | Interface language, UI font family, and idle/suspend locking policy | Live reload via resident watcher (and `rhyven settings`) |
| `themes.json` | Custom theme catalogue | New processes; resident watches valid theme changes |

The two TOML parsers support the specific tables and values below, not all of
TOML. Use double-quoted module names, arrays, numbers, `true`/`false` and `#`
comments. Each file is limited to **4 KiB**. Unknown names and invalid settings
are logged and skipped; oversized or unreadable files use startup defaults.

`theme` and `wallpaper` in the same directory are **saved selections**, written
by the choosers. They are not additional TOML settings. See
[file locations](#where-rhyven-keeps-things) for state, cache and generated output.

## The bar

### Lanes and modules

Put modules in `left`, `center` or `right`. A named lane replaces its default;
an omitted lane keeps its default. An empty list removes that lane. Remove a
module from every lane to hide it. Module content and format strings are not
configurable. Hardware-dependent modules may be absent on your machine.

The center lane is centered on the bar itself. In limited space, modules are
dropped or shortened; the last module in each lane is its positional anchor.

### The eighteen modules

| Name | Shows | Left click |
| --- | --- | --- |
| `processor` | CPU load | — |
| `ram` | Memory use | — |
| `temperature` | CPU temperature | — |
| `throughput` | Network receive/send rate | — |
| `wifi` | Wi-Fi link and signal | Control center (Wi-Fi tab) |
| `bluetooth` | Radio and connection status | Control center (Bluetooth tab) |
| `sound` | Output volume | Control center (Sound tab) |
| `microphone` | Input volume | Control center (Microphone tab) |
| `backlight` | Screen brightness | Control center (Home tab) |
| `battery` | Charge and charging state | — |
| `clock` | Time | — |
| `date` | Localized date | — |
| `workspaces` | Hyprland workspace pills | Activate the clicked workspace |
| `window-title` | Focused Hyprland window title | — |
| `media` | Active MPRIS player | Control center (Home tab) |
| `notifications` | Notification and do-not-disturb indicator | Control center (Notifications tab) |
| `tray` | Application StatusNotifier icons | Application-defined action/menu |
| `control-center` | Control-center button | Control center (Home tab) |
| `power-profile` | Current power profile | Cycle profile |

Workspace pills keep their own plate and show fewer pills when space is tight.
The window title disappears with no focused window, follows title changes, and
is ellipsized to available width. Title text is bounded to 120 characters plus
an ellipsis for longer titles, rather than a fixed 60-character display.

### Media

Add **Media** from Settings → Modules → Hidden and click its mode button in the
destination lane to cycle through Compact (cover only), Normal (cover and title,
the default) and Full (cover, title and artist). Alternatively add `"media"` to
an existing lane in `bar.toml` and set the mode in a separate table:

```toml
[bar.media]
mode = "full" # "compact", "normal" or "full"
```

Left-click opens the control center. Right-click toggles playback. Scroll up for
the previous track or down for the next. The module disappears when no player
is playing or paused. Rhyven uses local artwork supplied over MPRIS, including
Firefox's cached PNG previews. It center-crops the image once for both views.
If a player only supplies a remote URL or no usable image, Rhyven shows a music
symbol instead of making a network request.

### Plates and groups

A plate is the background behind one or more modules. A flat lane uses Rhyven's
default grouping: readings share plates, while clock and date open their own.
Use a nested list to explicitly group modules:

```toml
[bar]
right = ["throughput", ["wifi", "bluetooth", "sound"], "battery", "date"]
```

Explicit groups control plate boundaries, except workspace pills keep their own
plate. Lists support one level of grouping; flat entries are capped at 64.
The whole file must still fit within 4 KiB.

### `bare`: what carries no plate

```toml
[bar]
bare = ["tray", "control-center", "power-profile"]
```

These are also the defaults. `bare` replaces the default list, so `bare = []`
gives every displayed module a plate. It only styles modules; it does not add
them to a lane.

### Shape: ground, corners, margin, padding

All measurements are logical pixels. These are the complete shape settings:

| Table / key | Default | Accepted value |
| --- | --- | --- |
| `[bar] background` | `false` | `true` or `false` |
| `[bar] rounded` | Capsule (15 on the standard 30-pixel row) | Nonnegative number; drawn radius capped at half the shape's height |
| `[bar.margin] top`, `bottom` | `9`, `3` with floating islands; `6`, `6` with background | Each `0..64` |
| `[bar.margin] left`, `right` | `6`, `6` | Each `0..64` |
| `[bar.padding] top`, `bottom`, `left`, `right` | Each `0` | Each `0..64` |

`background = true` paints a continuous ground and raises module plates one
surface tone. `false` leaves wallpaper visible between plates. `rounded` affects
both the ground and module plates; workspace pills keep their capsule.

Margin is outside the bar; padding is inside it. Height is derived from the
30-pixel row plus vertical margin and padding, and the bar reserves that full
height from windows. With default margins and no padding it occupies 42 pixels.
Setting `background` alone does not add height. Edge values outside the bounds
are rejected, not silently clamped.

### Spacing

| Key in `[bar.spacing]` | Default | Meaning |
| --- | --- | --- |
| `plate` | `6` | Between plates |
| `module` | `12` | Between modules on a shared plate |
| `reading` | `6` | Between an icon and its text |
| `padding` | `18` | Inside a shared plate |
| `pills` | `4` | Between workspace pills |

Each accepts a number from `0` through `64`. Single-module plates use six fewer
padding pixels, workspace plates two fewer, floored at zero. Tray icons use half
the module gap. An icon without text has no reading gap.

### What you get with no file

This example makes the normal arrangement and measurements explicit:

```toml
[bar]
left = ["workspaces", "processor", "ram", "temperature", "tray"]
center = ["control-center", "clock", "power-profile"]
right = ["throughput", "wifi", "bluetooth", "sound", "backlight",
         "battery", "microphone", "notifications", "date"]
bare = ["tray", "control-center", "power-profile"]
background = false
rounded = 15

[bar.margin]
top = 9
bottom = 3
left = 6
right = 6

[bar.padding]
top = 0
bottom = 0
left = 0
right = 0

[bar.spacing]
plate = 6
module = 12
reading = 6
padding = 18
pills = 4
```

## Using the bar

Right-click `sound` or `microphone` to mute/unmute, `wifi` or `bluetooth` to
toggle the radio, and `notifications` to toggle do-not-disturb. Scroll over
`sound`, `microphone` or `backlight` to change the level.

Control-center panels and tray menus open below the bar. Clicking a control-center
bar module or the notification bell anchors the unified control center near that
module on the matching tab; `rhyven notifications` opens it on the Notifications
tab.

## Control center

Open the unified panel from `control-center` or use `rhyven controlcenter`.
Clicking a related bar module (Wi-Fi, Bluetooth, Sound, Microphone, or the
notification bell) opens the exact same unified panel pre-selected on that
module's tab. A vertical icon sidebar on the left switches between **Home**,
**Ethernet**, **Wi-Fi**, **Bluetooth**, **Microphone**, **Sound**, and
**Notifications**. Available hardware and services determine which controls
appear.

On **Home**, the profile card sits at the top, followed by the player card
while a player is active, output volume and brightness sliders, and overview
cards (clicking an overview card jumps directly to its tab). Both the bar
media module and the Home player card follow the most recently started player.
Click the source name to cycle through players and pin the selection until
that player stops or exits. Only supported controls are interactive. Click or
drag the timeline to seek, or use Left/Right while it has keyboard focus.

| Tab | Controls |
| --- | --- |
| Home | Profile card, active MPRIS media player, volume and brightness sliders, overview cards |
| Ethernet | Link information, enable/disable connection and select wired profiles |
| Wi-Fi | Radio, scan, join/disconnect, saved network removal, passphrase prompts |
| Bluetooth | Radio, discovery, discoverability, pair/connect/disconnect and remove pairing |
| Microphone | Input volume, mute and default input device |
| Sound | Output volume, mute, default output device, and per-application stream levels and mute |
| Notifications | Do-not-disturb toggle, Clear All, expandable history cards, links, actions and attachments |

Use sliders or the wheel for levels. Up/Down or Tab/Shift+Tab move through
controls, Home/End move to the ends, Enter activates, and Left/Right adjust
sliders or expand/collapse focused notification cards (Delete/Backspace dismisses
a focused notification). Escape or an outside click closes the panel. The panel
keeps fixed width and height across tabs so switching views or receiving updates
never resizes the window.

Wi-Fi prompts use Enter to connect and Escape to cancel; the reveal button
shows/hides the passphrase. Enterprise joining offers identity and password
fields, with Tab switching fields. This is not a general editor for certificates
or every enterprise authentication method; configure complex profiles through
NetworkManager tools. Network credentials and profiles belong to NetworkManager,
not a Rhyven configuration file.

Bluetooth discovery is temporary. Removing a device removes its pairing keys;
it must be paired again. The radio switch changes BlueZ's current `Powered`
state; Rhyven does not save that toggle as a preference across restarts.

## Tray and Bluetooth pairing

The resident service hosts StatusNotifier items. Tray clicks are forwarded to
the application, and its exported menu supplies actions, check items and
submenus. Menu contents are not configured in `bar.toml`.

In a tray menu, Up/Down or Tab/Shift+Tab select items, Home/End jump to the ends,
Enter activates, Right opens a submenu and Left returns. Escape backs out of a
submenu before dismissing the menu.

The resident BlueZ agent presents incoming pairing requests, including PIN or
passkey entry, code display and confirmation/authorization. Check the device and
code before accepting. Cancelling refuses the request. Pairing requires the
resident service; it is separate from `rhyven polkit` and the lock screen.

---

## Notifications

Rhyven serves `org.freedesktop.Notifications`: independent toasts on every
monitor, integrated notification history inside the Control Center's
**Notifications** tab, body markup and links, application actions and history.
Hovering a toast pauses expiry; queued toasts start counting down only when shown.
Default timeouts are 5 seconds for low urgency and 10 for normal urgency;
critical notifications have no default expiry. Senders can supply a timeout.

Open the Notifications tab from the bar bell, `rhyven notifications`, or the
bell icon in the Control Center sidebar. Expand cards to read more, use
available action/link buttons, dismiss individual records or clear history.
Actions are available only while the notification can still invoke them;
restored history does not replay old actions or toasts. Inline replies are not
implemented.

Do-not-disturb suppresses noncritical toasts, not critical ones. It does not replay
suppressed toasts when disabled. History and DND state persist in the bounded
notification store. While the Notifications tab is open, incoming notifications
appear there rather than in a duplicate toast column. There are no user-configurable
timeout, history-size or per-application notification rules.

## Screenshots

`rhyven screenshot` opens four capture targets:

| Target | Captures | Additional requirement |
| --- | --- | --- |
| All | All outputs | `grim` |
| Monitor | The overlay's current named output | `grim` and output-name support |
| Window | The active Hyprland window | Hyprland IPC `stableId` and `grim` toplevel capture support |
| Area | A rectangle you select | `slurp` and `grim` |

Choose a delay of **0, 3, 5, 10 or 15 seconds** and whether to include the cursor
**before clicking a target**: the click starts capture. Defaults are All, no delay
and no cursor. Enter captures; Tab/Shift+Tab switch target/delay/cursor rows;
Left/Right adjust that row, Up/Down enable/disable the cursor, and Space activates
the focused target or cursor switch.

The panel closes before capture. Escape closes the options panel; once capture
is detached, reopening the panel does not cancel it. Escape in `slurp` cancels
area selection.

PNG files are saved to `~/Pictures/Screenshots/` with timestamped names and
copied using `wl-copy`. Clipboard failure leaves the saved file and reports the
copy failure. There is no output-directory, format or delay configuration file.
Window capture needs compatible versions of both Hyprland and `grim`; installing
the helper alone does not prove that capability.

## Wallpaper

`rhyven wallpaper` browses `~/Wallpapers`. Set `RHYVEN_WALLPAPERS_DIR` to a
nonempty absolute directory to use another location, for example:

```sh
RHYVEN_WALLPAPERS_DIR=/path/to/wallpapers rhyven wallpaper
```

The gallery reads local files directly in that directory, not subdirectories.
It recognizes PNG, JPG/JPEG, WebP, GIF, SVG and BMP by the name in that
directory. A symbolic link there is shown under the link's own name with a
preview of the image it points to; one card stands for each image, so a link
beside its target, or two links to one image, show once — under the image's own
name when it is in the directory, otherwise under the first link name. A link
to nothing or to a directory is not shown; a link to an image over the size
limit below is shown and refused exactly as that image would be in the
directory itself. Search by filename or use
format filters. Tab switches search/grid focus, arrows navigate, the wheel
scrolls, and clicking a card or pressing Enter applies it and closes the gallery.
Animated formats are used as still images, not live wallpapers.

The chosen wallpaper is saved in `$XDG_CONFIG_HOME/rhyven/wallpaper` by its
resolved absolute path: symbolic links in it are resolved once, when it is chosen. The
resident scales it to cover each output, centered and cropped as needed; the
next lock uses the same image. There is no tiling, fit-mode or per-output image
setting. Keep the source file in place; a stored path to a removed file cannot
restore it.
The resident watches selection changes. An invalid or relative directory
override falls back to `~/Wallpapers` when `HOME` is usable.

Thumbnails, not source images, are cached under
`$XDG_CACHE_HOME/rhyven/wallpaper-thumbnails`, shared with the file manager and capped at 128 MiB. Invalid or stale
entries are discarded. A wallpaper file may be up to 64 MiB; application icons
keep their own 8 MiB limit. A file over that limit shows "Too large" in place of
its preview, and choosing it is refused with a desktop notification naming the
limit: the saved choice and the current wallpaper are kept. Unsupported images
may still fail to preview or apply even when their filename extension is
recognized.

## Files

`rhyven files` opens an ordinary window: the compositor tiles, moves, resizes and
closes it like any other, and running it again opens another. It needs
`xdg-shell`, not `wlr-layer-shell`. Its class is `rhyven-files`, for window rules:

```lua
hl.bind("SUPER + E", hl.dsp.exec_cmd("rhyven files"))
```

Nothing it does overwrites a file, and only emptying the trash deletes one for good. Delete goes to the trash,
and so does whatever Replace puts something else in the place of; where a disk has no
trash the operation is refused. A copy appears under its name once it is complete, and
one that is cancelled leaves nothing behind. Moving to another disk removes the
original only after its copy is written down. A folder that meets another of its name can be
merged into it: what is new is added, and each file both have is asked about.

Trash, in the sidebar, shows what is in it: the trash at home and the one each mounted
disk keeps, hidden files included. Right click restores what is picked to where it was,
making that folder again if it is gone and asking if the name is taken. The first button
beside the search field, or a right click on empty space, empties it after asking, and
deletes exactly the items it counted. Files there can be looked at and not opened. A disk
on the network is not looked through.

| Key | Action |
| --- | --- |
| Letters | Filter this folder; the first match is picked |
| Up, Down | Previous or next row |
| Left, Right | In a list, out of or into a folder; in a grid or a preview, previous or next |
| Home, End | First or last entry |
| Enter, double click | Open the folder, or the file with its default application |
| Space | Preview an image or a text file; again to close |
| Backspace | Up one folder, when the filter is empty |
| Alt+Left, Alt+Right, the side buttons of a mouse | Back and forward through where you have been |
| Ctrl, Shift + click, Shift + arrows, Ctrl+A | Pick several; so does dragging a box from empty space |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut, paste, here or with another application |
| Drag | Onto a folder, a place in the sidebar, a step of the path, the trash or another application |
| F2 | Rename |
| Ctrl+Shift+N | New folder |
| Ctrl+H | Show or hide hidden files |
| Ctrl+L | Type or paste a path to go to: from `/`, from `~` or from this folder. A file is shown in its folder |
| Delete | Move to the trash |
| Ctrl+Z | Undo the last operation, up to twenty back |
| Right click, Menu, Shift+F10 | What can be done here |
| Escape | Close the preview, then clear the filter; never the window |

`./install.sh` also installs what other programs find a file manager by. "Files" is in the
launcher, and "Show in folder" in a browser opens the folder with the file picked, unless
another file manager answers for that first. Folders open here once you choose it, as with
any other application:

```sh
xdg-mime default rhyven-files.desktop inode/directory
```

`rhyven files --select FILE...` opens a folder with those files picked.

What is dragged is moved within a disk and copied to another; hold Ctrl to copy either way.
What another application only lets be copied is never moved. Holding something at the top or
the bottom of the listing scrolls it. Dragging needs version 3 of `wl_data_device_manager`.

Files are copied through the desktop's clipboard, in the forms Nautilus, Nemo, Thunar,
PCManFM and Dolphin share, and as plain paths for a terminal. What was cut leaves the
clipboard once it is pasted. As with any Wayland application, what a window copied is
gone when that window closes, unless a clipboard manager keeps it. Only files on this
computer can be pasted, and a sandboxed application may not be allowed to open what it is
given.

Extract Here and Compress, in the right-click menu, need `bsdtar`, from libarchive, which
`pacman` already depends on. It opens zip, 7z, rar and the kinds of tar, and makes zip. What an
archive holds arrives whole, as the one thing in it or in a folder of its name, beside what is
already there and never over it. One that is protected with a password is refused.

Properties, in the right-click menu, says what the picked files are and how much they hold,
or the folder itself with nothing picked. A folder is counted in the background. Whoever owns
a file can change who may read, write and execute it there, and Ctrl+Z takes it back.

Open Terminal Here, in the right-click menu, opens your terminal in the folder you are in,
or in the one folder you picked. It is the terminal the launcher uses for `Terminal=true`
applications, and the one a file opens in when its application is one of those.

The sidebar lists your folders and the trash under Places and your drives under Devices, and
is hidden in a narrow window.
A drive that is not mounted is listed too, dimmed; pressing it mounts and opens it, and the
button at the end of a mounted one lets it go once everything is written to it. Drives come
and go by themselves. GIO reports them, through udisks where gvfs is installed. Without it
only what is already mounted is listed. An encrypted drive has to be unlocked elsewhere.
Anything mounted under `/run/media`, `/media` or `/mnt` is listed either way.
They are the desktop, downloads, documents, pictures, music and videos folders
`~/.config/user-dirs.dirs` names, under the names they really have;
`xdg-user-dirs-update` writes that file when a session starts, in the system's
language. One that points at your home directory is turned off, and one that is not
there is left out: nothing is ever created.

The buttons beside the search field make a folder, show hidden files, and switch
between list and grid. A window opens as a grid, or as a list if that is how one was last
left. Column titles sort, and so does a right click on empty space; the same one again turns it
round. Folders stay on top, and the next window
keeps the order. What lights up is what a click lands on: the
space between entries is the folder itself.

Files and folders wear the active icon theme. GIO says what each one is, as it does for
Nautilus, with a particular name and a general one (`application-pdf`, then
`x-office-document`; `folder-download`, then `folder`), and the first theme that has
either draws it. It goes by the name, and looks inside a file only when the name says
too little. The sidebar and the buttons use Rhyven's own glyphs.

Search ignores case and accents, so `musica` finds `Música`. Names sort by the
system's language (`LC_COLLATE`), and the interface speaks the `language` in
`rhyven.toml`.

While a name is being typed in the search field, the editing keys are the field's.
When a name is already taken the window asks whether to replace, keep both or skip.
The status line shows how far a copy is and can stop it; closing the window in the
middle asks first. Undo is forgotten when the window closes, and there is no redo.

The default application is the one your MIME configuration names (`xdg-mime`), and
opening a file never runs it. A folder shows at most 50,000 entries, and its count
gains a `+` when there are more. Text previews read the first 64 KiB.

## Themes

```sh
rhyven theme            # open the chooser
rhyven theme list       # list available keys
rhyven theme rose-pine  # select a key
```

The built-ins are `catppuccin`, `rose-pine`, `ayu-dark`, `aura`, `hack-the-box`,
`aurora-x`, `palenight`, `one-dark`, `kanagawa-wave`, `kanagawa-dragon`,
`catppuccin-latte`, `atom-one-light`, and `kanagawa-lotus`.

The chooser supports search, dark/light filtering, keyboard navigation and click
or Enter selection. Theme changes affect colors, not font sizes or layout metrics.
The selected key is saved in `$XDG_CONFIG_HOME/rhyven/theme`. New processes read
it at startup; the resident watches changes and repaints without restarting.
Already open overlays should be reopened to use the new theme.
At startup, a missing or unknown selection uses the first catalogue entry:
`catppuccin` with the built-ins, or the first valid entry in your custom file.

### Custom catalogue

A valid `$XDG_CONFIG_HOME/rhyven/themes.json` **replaces the built-in catalogue**;
it is not merged with it. List every theme you want available in that file.
For example:

```json
{
  "my-dark": {
    "displayName": "My Dark",
    "primary": "#cba6f7",
    "on_primary": "#11111b",
    "secondary": "#f9e2af",
    "tertiary": "#89b4fa",
    "error": "#f38ba8",
    "surface": "#1e1e2e",
    "on_surface": "#cdd6f4",
    "surface_variant": "#313244",
    "on_surface_variant": "#a6adc8",
    "outline": "#45475a",
    "hover": "#a6e3a1",
    "shadow": "#11111b"
  }
}
```

All fields above are required except `shadow`, which defaults to `surface`.
`displayName` is the visible label; all color values must be `#rrggbb`. `primary`
and `on_primary` color active controls; `secondary` supplies warning, `tertiary`
information, `error` danger, and `hover` hover/success accents. The surface,
text and outline fields supply the corresponding palette roles; `shadow` is the
background. Remaining roles are derived, not additional settings.

The file is strict JSON with string-valued fields, at most **256 KiB** and
**64 themes**. Keys and labels must be nonempty and unique. Text and muted text
must reach 4.5:1 contrast against the background, primary 3:1 against it, and
`on_primary` 4.5:1 against primary. Low-contrast themes are dropped individually;
syntax errors, missing/invalid colors, duplicate keys/labels or exceeding limits
reject the catalogue.

New processes fall back to built-ins if the file is absent or invalid. The
resident retains its last valid theme on an invalid/missing reload or an unknown
selected key. After editing, select a valid key with `rhyven theme NAME`; use
`rhyven theme list` to see what the file actually offers.

### Sharing the theme with Hyprland

Selecting a theme writes `$XDG_CONFIG_HOME/hypr/rhyven.lua` (normally
`~/.config/hypr/rhyven.lua`) and sends a best-effort `reload` over Hyprland's IPC socket.
Rhyven replaces this generated file: do not keep personal edits in it.
Read its three exported colors in `hyprland.lua`:

```lua
local ok, theme = pcall(require, "rhyven")
theme = ok and theme or {}

hl.config({
    general = {
        col = {
            active_border = theme.primary or "rgb(cba6f7)",
            inactive_border = theme.outline or "rgb(45475a)",
        },
    },
    misc = {
        background_color = theme.shadow or "rgb(11111b)",
    },
})
```

The fallbacks cover the first run before selecting a theme. This integration is
for Hyprland's Lua configuration, not a portable compositor theme format.

---

## Power menu

`rhyven powermenu` offers Lock, Suspend, Log out, Reboot and Power off. Every
action asks for confirmation, initially focused on Cancel. Choose the action,
then deliberately confirm; Escape backs out of confirmation or closes the menu.
Save your work before logging out, rebooting or powering off.

Lock invokes `org.freedesktop.login1.Session.Lock` over D-Bus and therefore
needs the resident/logind integration. Suspend, reboot and power off call
`org.freedesktop.login1.Manager` directly; log out sends Hyprland's exit
dispatcher over its IPC socket. These operations remain subject to system
authorization. For a direct lock independent of the resident service, use
`rhyven lock`.

## Locking the screen

`rhyven lock` covers every output until your account password is accepted by
PAM. Outputs share one password field. Enter submits, Backspace removes a
character, and Escape clears input **without unlocking**. The screen shows the
keyboard layout, Caps Lock status, time, localized date and account portrait
when available. It does not offer clipboard password entry.

The resident can also start the lock on a logind lock request, before suspend,
or after inactivity. Logind `Unlock` requests deliberately do not unlock it.
Without the supervisor's logind integration, use the direct command; without
the idle protocol, idle locking is unavailable. Idle inhibitors are respected.

### `rhyven.toml`

```toml
[appearance]
language = "en"
font_family = "Inter"

[session]
idle_lock_minutes = 10
lock_before_suspend = true
```

| Table / key | Default | Accepted value |
| --- | --- | --- |
| `[appearance] language` | `"en"` | `"en"` (English) or `"es"` (Español) |
| `[appearance] font_family` | Omitted (system default stack) | Installed font family name (up to 128 characters, no commas, quotes, backslashes or control characters) |
| `[session] idle_lock_minutes` | `10` | Integer `0..1440`; `0` disables idle locking |
| `[session] lock_before_suspend` | `true` | `true` or `false` |

Changes apply live when the resident service is running (repainting the bar, notifications,
pairing prompts and active settings panel), whether edited in `rhyven.toml` or via
`rhyven settings` (also reachable from the gear button in the Control Center profile card).
Short-lived overlays, `rhyven lock` and `rhyven polkit` read the saved appearance settings
when they start. With suspend locking enabled it holds a logind delay inhibitor until the
compositor confirms the lock, or **four seconds** elapse. This is bounded coordination,
not a guarantee that every hardware suspend/resume sequence has been validated. Check
locking on your own system before relying on it. Changing this file does not alter PAM
authentication.

## Authentication agent

`rhyven polkit` registers an unprivileged native polkit agent for its Unix session
and waits for requests. It opens no idle window and is independent of the
resident, overlay toggles and lock-screen PAM stack. Choose one authentication
agent for your session; Rhyven does not take over from another one.

- Read the message and action ID. Policy/vendor labels describe authority policy,
  not verified requesting-application identity.
- If multiple accounts are offered, click the selector or use Up/Down to choose
  an offered account. Tab/Shift+Tab move through available controls.
- Enter or Authenticate submits; Backspace removes characters. Clipboard,
  cut and paste are unavailable. Hidden responses are masked; an echo-enabled
  prompt deliberately displays its response. Input is limited to 1024 UTF-8 bytes.
- Long messages, prompts and errors scroll independently with the wheel or
  Up/Down when their region is focused.
- Escape or Cancel clears input and cancels the request. Clicking outside does
  not dismiss it. Focus loss cancels the current request.
- A failed attempt clears the response. A new empty prompt may be prepared;
  preparation failures offer manual retry. No old response is replayed, and
  no account lockout countdown is invented.

Only the selected output is covered. This is **not a secure desktop or session
lock**. Successful authentication is not proof that the privileged operation
succeeded. Temporary keyboard loss, removal of the dialog's output or closure by the
compositor cancels that request, but the agent remains available for a fresh request.
Typed responses are never restored. Requests without a keyboard/output are cancelled.

If the polkit authority disappears, Rhyven first cleans up the old session, then attempts
fresh registration after 1, 2, 4, 8 and 16 seconds. It never runs replacement native owners
concurrently; a cleanup timeout stops the process. Initial registration failure does not
retry, since another agent may already own the session. A stable registration lasting at
least 60 seconds resets the retry budget on the next authority loss.
Exhausted retries, Wayland connection loss or fatal display/backend failure still require
starting a new agent process. Look for `polkit.*` entries in the Rhyven log; no authentication
input is logged. Do not add an unconditional second launch on every resume.

Physical suspend/resume, live authority/GUI authentication and compositor resource churn
have not been validated; local tests do not establish end-to-end compatibility.

---

## Where Rhyven keeps things

| Location | Kind / contents |
| --- | --- |
| `$XDG_CONFIG_HOME/rhyven/bar.toml` | User configuration: bar |
| `$XDG_CONFIG_HOME/rhyven/rhyven.toml` | User configuration: locking policy |
| `$XDG_CONFIG_HOME/rhyven/themes.json` | User configuration: theme catalogue |
| `$XDG_CONFIG_HOME/rhyven/theme` | Saved selection: theme key |
| `$XDG_CONFIG_HOME/rhyven/wallpaper` | Saved selection: absolute image path |
| `$XDG_CONFIG_HOME/hypr/rhyven.lua` | Generated Hyprland colors; overwritten |
| `$XDG_STATE_HOME/rhyven/notifications` | Persistent bounded notification history and DND |
| `$XDG_STATE_HOME/rhyven/rhyven.log` | Diagnostic log; previous file is `rhyven.log.1` |
| `$XDG_CACHE_HOME/rhyven/wallpaper-thumbnails` | Disposable thumbnail cache |
| `$XDG_RUNTIME_DIR` | Session-local IPC/control files; not settings to edit |
| `~/Pictures/Screenshots/` | Saved PNG captures |
| `/etc/pam.d/rhyven` | System-owned PAM authentication stack |

Default XDG roots are `~/.config`, `~/.local/state` and `~/.cache`; application
data defaults to `~/.local/share`. Use absolute paths. Unsafe, unreadable or
relative roots may be rejected or fall back according to the feature; do not
rely on a working-directory-relative path. Runtime IPC needs the session's owned,
private `XDG_RUNTIME_DIR` and is not stored in `/tmp`.

Set `RHYVEN_WALLPAPERS_DIR` and `TERMINAL` before starting their respective
commands. `PATH`, `WAYLAND_DISPLAY`, `HYPRLAND_INSTANCE_SIGNATURE`,
`XDG_SESSION_ID` and D-Bus session variables normally come from your session;
they are not Rhyven configuration keys. Locale variables such as `LANG`,
`LC_TIME`, `LC_CTYPE` and `LC_ALL` affect localized dates and composed input.
Rhyven has no separate locale or clock-format setting.

## When something is missing

Read stderr or `~/.local/state/rhyven/rhyven.log` (under `XDG_STATE_HOME` when
set). State/error messages are always enabled. Enable extra diagnostics at
process startup with:

```sh
RHYVEN_LOG_LEVEL=debug rhyven
```

Only `debug` enables extra logging (case-insensitive); an unknown nonempty value
is reported. The log rotates at startup if the existing file is at least 1 MiB,
retaining one previous file; it is not a hard size cap during a long-running
session. Native authentication strips `POLKIT_DEBUG` and `G_DBUS_DEBUG` before
initialization because those diagnostics can expose authentication data.

| Symptom | Check |
| --- | --- |
| Binary cannot load | Install linked libraries; the `pkg-config` check needs development metadata too |
| No bar or overlays | Active Wayland session, layer-shell support and logged graphics errors |
| Missing icon glyphs | Symbols Nerd Font installation and system font fallback |
| Missing applications | Desktop entries in XDG data roots; reopen the launcher |
| Module not visible | Spelling, lane membership, available space, hardware and service availability |
| Configuration appears ignored | Correct XDG path, table names, 4 KiB cap and a resident restart |
| No notifications | Resident running, session bus available, no competing notification server; DND for ordinary toasts |
| No audio controls | Running PipeWire/WirePlumber services, not just their installed libraries |
| Network/Bluetooth control fails | NetworkManager/BlueZ availability, hardware and system authorization |
| Brightness will not change | Backlight device, active logind session (`SetBrightness`) or sysfs write permissions |
| Screenshot fails | Helper named in the error; window capture additionally needs compatible toplevel support |
| Lock covers nothing | `ext-session-lock-v1` support and checker startup errors |
| Password rejected | System PAM/account policy; look for the `login` fallback, which is not itself a rejection |
| No automatic lock | Resident, logind, session settings and idle protocol/inhibitors for idle locking |
| Polkit agent will not start | Existing agent, polkit authority, linked libraries and display requirements |
| Custom theme missing | Catalogue replacement semantics, exact key, schema/contrast diagnostics |

For application/icon diagnostics, the legacy utilities are
`rhyven --list-apps`, `rhyven --resolve-icon=NAME` and
`rhyven --decode-icon=PATH`. `rhyven --list-streams` lists audio streams for
diagnosis. They are not additional desktop panels. Test/corpus environment
variables and internal helper commands are not supported user configuration.
