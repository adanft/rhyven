# Wayface

Minimal GPU-rendered Wayland launcher written in Rust without third-party Rust crates.

## Current behaviour

- Opens a transparent, full-output `wlr-layer-shell` surface.
- Draws a `#181825` `488 × 548` panel with an `18px` corner radius and a `2px` `#45475a` border at its center using EGL and OpenGL ES 2.
- Draws a `#313244` search input with a `999px` radius, producing a full pill shape after geometry sanitization.
- Shows a single-line UTF-8-safe editable search field near the panel top: cursor movement, Shift selection, replacement, Backspace/Delete, Home/End, Ctrl+A, and Ctrl+word deletion all use the compositor-provided XKB keymap through xkbcommon. The active selection is drawn behind text and the caret above it; Escape still dismisses the launcher. Keyboard repeat follows `wl_keyboard.repeat_info`, and the caret blinks through a Linux `timerfd` integrated with the Wayland poll loop.
- Supports core Wayland clipboard text: Ctrl+C copies the selected query text, Ctrl+X copies then removes it, and Ctrl+V inserts the current selection. `text/plain;charset=utf-8` is preferred over `text/plain`; reads are nonblocking pipes limited to 1 MiB and invalid UTF-8 is discarded. Copy and cut only run while the launcher holds a current seat input serial; the serial is cleared on keyboard focus/capability/seat loss.
- Uses the compositor-provided XKB keymap for text input, including locale-selected XKB Compose tables for dead keys and Compose sequences (for example, `´` then `a` produces `á`). The completed character is inserted once; a held completing key then repeats its ordinary base text. If the system has no Compose table or state, Wayface reports that dead-key/Compose input is disabled and continues with ordinary XKB text input. IME composition protocols remain intentionally out of scope because Wayface targets English and Spanish input.
- Closes when a pointer button is pressed outside the rounded panel.
- Discovers visible non-terminal XDG desktop entries once per launcher session, filters them by the search text, renders up to sixteen tiles with system icon-theme images when available (otherwise glyph fallbacks), and launches the first matching tile with Enter or a tile click.

The transparent full-output surface is intentional: a 488×548 surface cannot receive clicks outside its own bounds in Wayland. It lets the application implement reliable outside-click dismissal without global input capture.
The layer surface uses an exclusive zone of `-1`, so the panel is centered against the full physical output and may overlap a top bar.

## Architecture

```text
app       Wayland lifecycle and outside-click policy
platform  Small FFI boundary for Wayland, xkbcommon, Pango/PangoCairo text, and shared Cairo image surfaces
render    EGL/OpenGL ES 2 surface, glyph/icon texture caches, and drawing
ui        Reusable rounded rectangles, text/search-input models, panel layout, and hit testing
```

`platform::wayland` is the only module allowed to know Wayland request opcodes and C ABI details; `platform::font` isolates Fontconfig, FreeType, Pango, PangoCairo, text-specific Cairo operations, and system font fallback policy; `platform::cairo` owns the shared Cairo image-surface and context ABI used by text and icon rasterization. Complete UTF-8 text runs are shaped by Pango and rasterized through Cairo into bounded alpha textures, avoiding hardcoded font paths and per-character layout. The rendering backend is independent from Wayland event handling, while `ui` owns logical visual geometry and text placement. `RoundedRect` supports per-corner radii, RGBA fill, an optional border, and antialias softness; it is suitable for panels, cards, buttons, and inputs.

The event loop uses `wl_display_prepare_read`/`read_events`/`cancel_read`/`dispatch_pending` plus a one-shot `timerfd`, avoiding blocking Wayland dispatch and busy polling. One icon worker resolves local themes with Noctalia-compatible GLib/GIO policy and bounded librsvg/Cairo SVG plus libpng PNG decoding; it signals the owner loop with Linux `eventfd` only after enqueuing a result. The owner thread alone mutates launcher state and uploads GLES textures. Its job queue holds 16 requests and its result queue holds 8 decoded icons. Full job queues retain glyph fallbacks for a later nonblocking retry; a full result queue discards the just-decoded result, leaving the fallback and retry eligibility in place. Results carry a source/scale generation and are ignored after visible icon sources or output scale changes. Theme signatures are checked every 60 seconds and invalidate the visible icon cache when roots or resolved theme directories change.

## Requirements

- Rust toolchain
- A Wayland session with `wlr-layer-shell` (Hyprland provides it)
- System libraries: `wayland-client`, `wayland-egl`, `EGL`, `GLESv2`, `Fontconfig`, `FreeType`, `Pango`, `PangoCairo`, `xkbcommon`, `glib-2.0`, `gio-2.0`, `gobject-2.0`, `librsvg-2.0`, `cairo`, and `libpng`. GLib/GIO provide schema-safe icon-theme policy access; Pango/PangoCairo/Cairo provide bounded shaped-text rasterization; librsvg/Cairo and libpng perform bounded local PNG/SVG icon decoding.

Verify the development libraries before building:

```sh
pkg-config --modversion wayland-client wayland-egl egl glesv2 fontconfig freetype2 pango pangocairo xkbcommon glib-2.0 gio-2.0 gobject-2.0 librsvg-2.0 cairo libpng
```

On Arch these are supplied by the `wayland`, `libglvnd`, and Mesa driver packages.

## Run

```sh
cargo run
```

Run it inside an active Wayland session, not from a plain TTY.
