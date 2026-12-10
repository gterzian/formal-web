# embedder

The embedder layer owns the top-level application lifecycle, window management,
browser chrome, and the redraw loop. It delegates to content and net
processes through the `webview` and `user_agent` crates.

The cross-process rendering cycle these backends drive is documented in
`user_agent/README.md` ("Rendering pipeline").

The embedder crates never depend on the ipc crates (`ipc`, `ipc-channel`,
`ipc_messages`); the `webview` crate re-exports every browser-facing type and
interface they need.

Each embedder owns its own user-event bus (`FormalWebUserEvent`, its own
`UserEventSink`, and its own `webview::Embedder` implementation) and its own
copy of the shared helpers (clipboard, screenshot encoding, startup URL
resolution, viewport snapshot). The two embedders are deliberately
independent so the AppKit app never builds winit/Blitz/GPU code.

## Windowed backend selection

The headed app is provided by one of two backends, selected at compile time
in the root `embedder` crate: on macOS the AppKit backend is the default and
the winit windowed backend is **not compiled** unless the `winit_embedder`
feature is enabled (`--features winit_embedder`); on other platforms the
winit windowed backend is the only option and the feature is a no-op.

**Automation always runs on the winit embedder — never the AppKit one.**
`run_cdp`/`run_webdriver` dispatch to winit unconditionally (headless or
headed), and `mac-embedder` has no automation entry points; the AppKit
app is only ever the headed default browser. Headless automation works on
any configuration; headed automation on macOS requires the `winit_embedder`
feature (without it the winit windowed app is not compiled and the command
fails with a clear error).

- **`mac-embedder`** (AppKit): the default on macOS. Native AppKit chrome
  (menu bar, `NSToolbar`, tab strip), zero-copy IOSurface presentation via
  the content layer's `contents`, and a `CADisplayLink` pacing animated
  content via `WebviewProvider::frame_needed`, which it also reports the
  interval to the target refresh with (the user agent forwards it as the
  graphics process's composition deadline; the winit backends pass `None` and
  the default display deadline is used).  Menu key equivalents run
  through `NSMenu::performKeyEquivalent` so unbound ⌘-combinations still
  reach the web content.  Mouse events over the titlebar/toolbar/tab-strip
  region pass through to AppKit; the web viewport is the window's
  `contentLayoutRect` minus the tab strip row.
- **`winit-embedder`**: winit windows with a Blitz-rendered chrome. The
  only option on non-macOS platforms; on macOS it is built and used only
  when the `winit_embedder` feature is enabled.  It also provides
  `HeadlessEmbedderApp` (`winit-embedder/src/headless.rs`), the headless app
  used by automation.

The AppKit backend presents a sublayer's `contents` only for the layers a
composition presents with a surface — a clean layer arrives as topology only
(see `graphics/README.md`, "Surface delivery invariants").  A presentation path
that creates a sublayer outside such a composition (the tab-switch
re-presentation in `reconcile_sublayers`) must therefore supply the surface
retained for that layer; setting `contents` without a change is what makes
Quartz Debug flash a layer.

Sublayer geometry is per layer's own parent, and both presentation paths
(`handle_new_layers` and the tab-switch `reconcile_sublayers`) must compute it
the same way: a layer's clip is a top-down rect in its parent's pixel space, so
its frame is `clip[0] * scale` horizontally and flipped about **the parent's**
height vertically (the root navigable's height for a child of the web layer, a
child frame's height for a frame nested inside it).  Flipping about the root's
height instead puts a grandchild iframe outside the child frame that contains
it, where it is not visible.  Both paths also mask a navigable sublayer that
has sublayers of its own, so an embed site that is only partly inside a child
frame's viewport is clipped to the frame instead of drawing over the parent
page.

### Multi-window and multi-tab

When tab state changes, the chrome HTML is fully regenerated with one tab
button per open tab; hit-testing uses the `id` attribute from the DOM (not
node IDs) to avoid stale references after HTML rebuilds.

## Known gaps in the AppKit backend relative to winit

- **IME is not implemented.** The AppKit backend sends `KeyDown`/`KeyUp` events
  only; text composition (CJK and other marked-text input) requires the
  `NSTextInputClient` protocol on the web content view, which is not yet wired.
  Basic ASCII text input into page fields works through `KeyDown` text.
- **Touch events are not handled** (desktop macOS has no touch input; winit's
  touch path is for trackpads/tablets).
- **JS-driven titles are not propagated.** The content process reports a
  top-level document's parsed `<title>` after parsing, but titles changed
  later via JS (`document.title = …` or DOM manipulation of the title
  element) are not sent, so a page that sets its title after load keeps the
  parsed title.
- **Session history is not implemented.** The History menu's Back/Forward items
  are disabled; Reload re-navigates to the tab's committed URL because the
  user agent has no reload command.

## Webview teardown

Every embedder path that drops a tab or window must call
`WebviewProvider::close_webview` for each webview it drops. The call is what
destroys the tab's top-level traversable in the user agent and stops its
content process; dropping only the embedder-side state leaves the traversable
(and a whole content process) alive. The AppKit tab-close and window-close
paths and the winit window-close path do this; a new close path must too.

## Remaining work (roughly in priority order)

- **Address-bar Enter opens a new tab instead of navigating** (under
  investigation).
- **Tab close button** — needs a `ChromeAction::CloseTab(usize)` action,
  a `WebviewProvider::close_webview` call for the closed tab, and cleanup of
  the tab state, compositor, and webview-to-window mapping.
- **Tab reordering** — drag-and-drop in the chrome HTML plus `tab_order`
  updates; tab drag-out to a new window would follow.
- **Window title sync** — the content→UA title plumbing exists (parse-time
  titles); the winit window title is not yet set from it.
- **About:blank navigation of an existing tab** logs a content-process
  "unknown document id" error during navigation finalization, although the
  URL still ends up as `about:blank`.  New top-level traversables to
  `about:blank` (new tabs, new windows, CDP startup) work; only the
  existing-tab path is affected.
- **Browser history integration** — remove the per-tab `committed_url` /
  `pending_url` tracking in favour of the user agent's session history once
  that's implemented.
- **CDP multi-target support** — expose each tab/window as a separate CDP
  target (`Target.getTargets`, `Target.attachToTarget`).
- **Headless/headed sharing** — some input-event dispatch helpers are
  duplicated between `WindowedApp` and `HeadlessEmbedderApp` and could be
  extracted into shared utilities.
- **Performance** — the chrome HTML is fully rebuilt whenever tab count
  changes; a virtual-scrolling tab strip or incremental DOM updates would
  scale better for many tabs.
