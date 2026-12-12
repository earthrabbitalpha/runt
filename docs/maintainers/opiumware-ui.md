## Opiumware UI

The UI is a Tauri 1.8 app (Rust + WKWebView). With the patch it starts: a real
window, the custom-protocol task machinery that serves `tauri://`, and the
Tauri frontend. Verified with a plain run: 70+ seconds, no faults, no
unrecognized selectors (with and without `ROSEMARY_LOG_UNRECOGNIZED`).

How it was made to start: the earlier "dies at Opiumware+0x324896, a tail
call inside wry's msg_send wrapper with rsi = 0" was a misdiagnosis. That
address is `movq (%rdx), %rsi` in `cocoa_foundation`'s `NSFastIterator::next`,
a **null dereference of `state.mutations`**, not an unwinder/`@catch` problem:

1. `dictionary_enumerate` (and only it; the array/set/enumerator versions
   already did) returned `0` for an empty or exhausted dictionary *without*
   filling `state`. cocoa_foundation reads `state.mutations` after *every*
   refill, empty answer included, so an empty `__NSCFDictionary` crashed the
   guest. Fix: `dictionary_enumerate` hands out the `NEVER_MUTATED` guard (and
   the caller's buffer as `items`) before the `batch == 0` early return.
2. wry's custom-protocol machinery (`InnerWebView::new::start_task`) builds its
   answer with `-[NSHTTPURLResponse initWithURL:statusCode:HTTPVersion:headerFields:]`,
   which was unimplemented and aborted by name. Fix: implement it (plus a
   dictionary-of-strings reader), filling the `Body<Response>` of a freshly
   allocated object via the new `corefoundation::boxed::place_contents`.
3. `-[TaoWindow isMovableByWindowBackground]` (an NSWindow property getter) was
   missing; tao asks it during window setup. Returns the default (`NO`).
4. The real `@try`/`@catch` gap: an image that links **no C++ runtime** (the UI
   does not link libc++, Roblox does) imports `___objc_personality_v0` as data,
   and `publish_personality` recorded the routine's address but never wrote the
   slot, so the last import stayed unbound and any unwind through an
   exceptions table would have jumped to zero. `publish_personality` now writes
   every `___objc_personality_v0` slot, like `publish_root_record` does for
   `_OBJC_EHTYPE_id`.
5. The Tauri IPC scope: Tauri's `Window::on_message` classifies the command
   origin as local only when `webview.url()` shares the scheme, host and port
   of the app's configured URL (`tauri://localhost`). This runtime serves the
   frontend from `file://<bundle>/Contents/Resources/_up_/<host>/<path>`
   (`servable_base`, because WebKitGTK has no handler for custom schemes), so
   `-URL` reported a `file:` URL and **every** command was rejected with
   "Scope not defined for window `main` and URL …". Fix: `-URL` inverts the
   mapping for pages under a bundle's `_up_` directory and reports
   `tauri://<host>/<path>`, bundle detected from the URL itself (this process
   is Rosemary, in the nix store, so `bare_guest_executable` is not usable
   here). WebKitGTK still resolves the relative assets against the real
   `file:` base, so both the document origin and the load path are right.
6. Corrupted page head: the page sometimes started with `E html>` and pushed
   the layout down. The guest's malloc zone and this process's allocator share
   the address space; a range the zone freed while the response `NSData` still
   borrowed it could be handed to this runtime's copy, and the zone then
   rewrote the first word of that region during the request teardown, between
   `didReceiveData` and `didFinish`. That zeroed the first eight bytes of the
   served HTML (the `<!DOCTYP` of `<!DOCTYPE html>`). Fix: `SchemeTask` keeps a
   second copy, allocated a moment later, and `scheme_task_body` serves from
   that one. Reading the body again from the `NSData` later is not safe (the
   borrowed guest buffer may be freed), and keeping it in an anonymous `mmap`
   made the teardown fault on `free` and abort the process, so the second heap
   copy is the working answer.

Findings that still matter:

- The custom-scheme task path **is** what runs: the trace above was reached
  through wry's own `start_task` closure, so the earlier note that "wry does
  not register a URL scheme handler on macOS" is wrong for this wry version.
  Do not remove or stub the scheme-task machinery (`serve_custom_scheme`,
  `SCHEME_TASKS`) without re-checking that the frontend still loads.
- `objc_exception::try` (`RustObjCExceptionTryCatch`) wraps a closure in
  `@try`/`@catch`; for it to catch, the unwinder needs a live personality and a
  matching `_OBJC_EHTYPE_id`. The executor's own C++ runtime supplies the
  personality via `bind`; C++-less images now get it via `publish_personality`.
- `_OBJC_EHTYPE_id` must carry the **real** `libc++abi` type_info vtable word;
  a standalone copy never matches what the guest compares against. That was
  tried and reverted as insufficient; kept that way.
- Debug scaffolding used while chasing it (a trace in `objc/src/msg.rs`, unwind
  tracing, an early return in `cxxlib.rs`) has been removed. Do not land it.

Do not "fix" executor gaps by stubbing certificate verification or the TLS
stack. Keep the patch rebasable against Rosemary `main`, and drop it if upstream
lands the same APIs. Re-check imports with
`rosemary --analyze <host path to libOpiumware.dylib>` (executor) and
`.../Opiumware.app/Contents/MacOS/Opiumware` (UI); both print `0 unbound`.
