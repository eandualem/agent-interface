# Wry 0.57.1 embedding patches

This is the crates.io Wry 0.57.1 source under MIT OR Apache-2.0, with both
licences retained; trailing whitespace in SECURITY.md is normalized. The patches:

- Enable WebKitGTK process sandboxing in `WebContextImpl::create_context`, before a WebView is constructed.
- Focus the GTK child on native pointer clicks so keyboard input stays there
  after pointer movement. Retain the embedding X11 parent XID and focus it when returning to native controls,
  instead of focusing GTK's intermediary window.
  `WebViewExtUnix::focus_window` focuses the child again without a click, and
  `WebViewExtUnix::has_focus` asks X whether the child has the focus.
- Preserve GTK ownership of its realized GdkWindow and reparent it beneath the
  X11 container instead of replacing it with an unregistered foreign window.
  Destroy GTK synchronously before its owned container, including construction
  failures; never destroy a borrowed non-child container. Disable its frame
  synchronisation, which a compositing window manager stops answering once the
  window is a child.
- Add `WebView::set_hole` (macOS and X11 child views): cut a rectangle out of
  the view so a native panel drawn beneath shows and takes the pointer there.
  macOS masks the view's layer and returns no view from `hitTest:` inside it;
  X11 sets the container window's bounding and input shapes through XFixes,
  and returns an error when libXfixes, XFixes 2 or input shapes (Shape 1.1)
  are missing or the server refuses the shape.
- On macOS, let document views decline file and image drags in WebKit’s
  separate drag hit test. Other drag types still use the WebKit implementation.
- Hold a weak WebView reference in its content manager's IPC handler, avoiding a
  reference cycle after a document is closed or its revision changes.

WebKitGTK API 4.1 defaults to disabled sandboxing and requires this call before
any web process exists. The app also verifies the setting before loading HTML.

The workspace patches crates.io to this source because Wry does not expose the
native context before constructing a view. Remove the corresponding patches when
upstream Wry provides these sandbox, focus, teardown and cut-out guarantees.
See [WebKitGTK's sandbox setter](https://webkitgtk.org/reference/webkit2gtk/stable/method.WebContext.set_sandbox_enabled.html).
