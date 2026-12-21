# Clipboard paste chord completion

This is egui-winit 0.37.0 from crates.io, upstream egui commit
`7c0b40402271e8d40cda69f87cf3c2617c2e4382` (the package's `.cargo_vcs_info.json`),
with its MIT and Apache-2.0 notices (LICENSE-APACHE / LICENSE-MIT, carried over —
the published package references them from the repository root). The package
manifest retains registry dependency versions; no dependency is fetched from a
moving Git branch. The local changes are in `src/lib.rs`, `src/canvas_shortcut.rs` and
`src/clipboard.rs`, plus this file.

## Native canvas standalone-via shortcut

After AltGraph handling, Command/Ctrl+Shift+X on the canvas bypasses Cut
and follows the same tracked press and release path as other keys. The adapter
uses its latest modifier state, including pending changes. Unmapped non-Latin
characters fall back to physical X; mapped letters retain their layout meaning.
Text widgets and Windows Shift+Delete retain native clipboard handling.

## AltGraph text

Track named AltGraph (also physical Right Alt on Windows) until release or
focus loss. Printable characters go to Text before clipboard and physical-key
fallback, so e.g. Polish ź cannot trigger X. Track dispatched keys by physical
identity until release or focus loss: each press dispatches its own logical key,
updates the stored key for release pairing, and releases any previous logical key
for that physical key if Shift or a layout change altered it while held, while a
change in AltGraph state neither strands a key nor turns a text-only press into a
key release. Recheck against the app's
`native_alt_graph_text_reaches_the_field_without_physical_shortcuts` and
`native_repeats_dispatch_updated_logical_key_and_pair_release` tests on updates.

## What changed and why

Upstream translates an ordinary Cmd/Ctrl+V press into `Event::Paste` only when
the OS clipboard read returns non-empty text, into `Event::PasteImage` when it
returns an image — and into **nothing at all** when the read comes back empty or
unsupported (the `is_paste_command` branch returns early with no event). The raw
`Event::Key` is swallowed too, so application-level paste handlers (PCBcraft's
library editor canvases, issue #417) can never see the chord on an empty or
unsupported clipboard.

The vendored branch now emits `Event::Paste("")` in that last case: the chord is
a *completed clipboard read* even when the read yields no usable payload. This
mirrors the local eframe patch that publishes `Event::Paste("")` for empty
menu-triggered `RequestPaste` reads (`vendor/eframe/PATCH.md`, "Clipboard read
completion"). `Event::Paste("")` is a no-op for `egui::TextEdit` (empty inserts
are ignored), so native text-widget editing is unchanged; text and image reads
keep the upstream `Event::Paste(text)` / `Event::PasteImage` events.

## Testing seams

winit's `KeyEvent` cannot be constructed outside the winit crate
(`platform_specific` is `pub(crate)`), which makes the translation boundary
unreachable for tests. Three `#[doc(hidden)]` methods on `State` close that gap
without changing behaviour:

- `translate_keyboard_input_for_testing(physical_key, logical_key, text, state)`
  runs the same body as `on_keyboard_input` (extracted, unchanged, as
  `translate_keyboard_input`).
- `set_modifiers_for_testing(modifiers)` sets the state normally updated by
  `WindowEvent::ModifiersChanged`.
- `set_test_clipboard(text, image)` seeds `Clipboard.test_content`, consulted
  ahead of the real backends by `get()`/`get_image()`: `Text`/`Image`/`Empty`
  payloads reproduce the three OS clipboard states deterministically.

`clipboard_translation_tests` in `src/lib.rs` covers all three clipboard states
plus the copy chord and the shifted-chord raw-key path. Application tests drive
the same seams to feed real translated events into the editor harness; they do
not need a `Window`, an event loop or an OS clipboard.

## SolidCraft's egui

The workspace takes egui itself from SolidCraft's vendored copy (see
`Cargo.toml`), whose `ViewportBuilder` has an extra `native_owner` field.
`create_winit_window_attributes` names it as `native_owner: _`, exactly as
SolidCraft's own egui-winit does: the WGPU backend applies it when it creates an
owned window, and PCBcraft sets no owner. This is a compile fix only; no window
attribute changes.

## Maintenance

The SolidCraft v0.61.0 migration carries its `TitlebarButtonsHidden` viewport
command handler from `vendor/egui/crates/egui-winit/src/lib.rs` at
`4779e45a4dc7e81bded1b43a708281fc55cd3988` (MIT OR Apache-2.0). It delegates
to the pinned winit macOS extension and is a no-op on other platforms. The
clipboard completion change and test seams above remain local patches.

Keep this dependency patch separate from document and workspace models. Reassess
it when updating egui-winit, comparing `src/lib.rs` and `src/clipboard.rs` with
the pinned upstream package and retaining the regression tests. Remove the
emission change if upstream publishes a completion event for empty paste reads
itself. This is a local patch, not an upstream release or published fork.
