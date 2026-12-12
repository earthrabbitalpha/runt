## Rosemary source patches

The patches are split by feature, not kept as one executor-wide diff. They are
**not** applied to the running system by the installer; they patch Rosemary
itself. Apply them in the order in [`patches/series`](patches/series);
[`patches/README.md`](patches/README.md) lists what each one fixes. This split is
deliberate: each patch should be reviewable and proposable upstream on its own.
`crates/runt-core/src/patches.rs` embeds them.

- Vanilla Roblox needs none of them.
- The executor and UI need the whole series: it resolves every import
  `libOpiumware.dylib` and the UI Mach-O have, and supplies the AppKit,
  Foundation, WebKit, Metal and exception APIs they call.
- The WebSocket-specific patch is `rosemary-websockets.patch`: the executor
  creates a select-interrupt pipe and calls `fcntl(F_SETNOSIGPIPE)` on it.
  Darwin hangs that flag on the fileglob; this crate refused the command with
  `EINVAL` before the patch. The patch records the flag for any descriptor,
  answers `F_GETNOSIGPIPE` from the fileglob state, keeps `MSG_NOSIGNAL` on
  sockets, and holds `SIGPIPE` off around pipe writes so a closed pipe yields
  `EPIPE`. It touches `crates/darwin/src/fcntl.rs`, `net/sockopt.rs` and
  `net/socket.rs`.
- `rosemary-copyfile.patch` adds the `libcopyfile` shims:
  `copyfile_state_alloc`, `copyfile_state_free`, `copyfile_state_get` and
  `fcopyfile`. It copies data, mode and times, reports
  `COPYFILE_STATE_COPIED` for Rust's `std::fs::copy`, and falls back from clone
  requests. This closes the last imports in `libOpiumware.dylib` and the UI.
- `rosemary-foundation-nocopy-data-release.patch` keeps a buffer handed to
  `NSData -initWithBytesNoCopy:length:freeWhenDone:YES` (and the matching class
  method, and the `-deallocator:` block), and to
  `CFDataCreateWithBytesNoCopy` or a `CFString...NoCopy` constructor with a
  malloc allocator, until the object is deallocated, which is when Apple
  releases it. Freeing it when the constructor returned made wry's
  custom-scheme handler free its response body twice - it hands the body over
  and then drops the `http::Response` that owns it - so the UI died with
  `malloc: Double free of object` and `SIGABRT` during frontend load. Data
  keeps the handoff beside its `Vec<u8>` in `DataContents`; a `CFString` cannot
  hold one in its four words (a literal is laid out by the linker), so
  `string::defer_release` keeps it beside the object until `-dealloc`. Do not
  revert to an immediate free or to leaking the buffer.
- `rosemary-foundation-block-timers.patch` adds
  `+[NSTimer timerWithTimeInterval:repeats:block:]` and the scheduled form.
  The block is copied, runs with the timer as its argument on the main run
  loop, and is released with the timer; `-dealloc` gives back the target, user
  info and block. Programs queue main-thread work this way when they have no
  target and selector.
- `rosemary-webkit-scheme-tasks.patch` answers a custom-scheme request whether
  the guest handler answers during `-startURLSchemeTask:` (wry) or later, on
  the main thread or a worker thread, with the GTK request referenced until
  `-didFinish` / `-didFailWithError:`. It also takes the served body copy once,
  in `-didFinish`, instead of `Box::leak`ing a fresh copy of the whole
  accumulated body on every `-didReceiveData:` chunk, and releases the task's
  `NSURLRequest` and GTK request with the record. The copy is still after the
  guest's request teardown (which can rewrite the buffer `NSData` borrowed), so
  the corrupted page head does not come back.
- `rosemary-webkit-keyboard-focus.patch` applies a focus request that arrives
  before GTK has committed its toplevel. `Command::Focus` found no window in
  `windows` and did nothing, so a page took clicks but no keys until a popup
  (a context menu) re-ran `focus_keyboard`. `new_toplevel` now does that once
  the window exists; the compositor test
  `focus_named_before_the_toplevel_commit_is_applied_when_it_arrives` covers
  it. This is what made typing into the Tauri executor UIs work.
- `rosemary-initializer-order.patch` runs image initializers in dependency
  order. The report lists images breadth-first, which is not "dependencies
  before dependents" across a diamond; reversing it ran an executor UI's
  constructor before libc++ initialised `std::cout`, and the first `sentry`
  read a null
  vtable. `LinkReport::initializer_order` is a depth-first post-order over the
  recorded dependency edges, and both the startup path and `dlopen` use it.
- `rosemary-near-image-placement.patch` keeps later PIE images and
  `mach_vm_allocate` results in the main executable's 4 GiB window. dyld places
  them near the executable; a host `mmap` answer in the `0x7f...` range breaks
  guests that write a 32-bit relative jump from the main image to a dylib or a
  trampoline. Raptor does exactly that, and its jump target landed in an
  unmapped hole before the patch. This is a placement property, not a stub.
- `rosemary-kern-not-supported.patch` names XNU's `KERN_NOT_SUPPORTED` (46), so
  callers report that error instead of “unknown error code”.
- `rosemary-objc-classlist.patch` is the standalone `objc_getClassList` /
  `objc_copyClassList` fix. The rest of the Objective-C runtime additions are
  in `rosemary-objc-runtime-extra.patch`.
- Keep the patches independent of each other where possible. If two need the
  same file, add them as separate hunks and put the file in `series` in the
  order that applies; the split series is tested against the pinned commit.
- Do not commit Rust sources here; this repo only carries the `.patch` files and
  the `series` file.
- Upstreaming is the intended long-term path. Follow
  [`patches/UPSTREAMING.md`](patches/UPSTREAMING.md) for the PR-sized split.
  Rosemary's `AI_TOOL_POLICY.md` applies: a human reviews and submits every
  change, and no tool or AI may be a co-author.

Rebase procedure: `git clone` Rosemary, apply the series in order, `nix build
path:.` (or Cargo), run `rosemary --analyze` on `libOpiumware.dylib` and the UI
binary, expect their import result to match the last known-good build, then
smoke-run `runt-roblox` for 60 s and confirm no `nothing satisfied` faults. For
the WebSocket patch, run `cargo test -p darwin --lib f_setnosigpipe` in a
Rosemary checkout (or `nix develop --command cargo test -p darwin --lib
f_setnosigpipe`), then `WebSocket.connect` to a public echo server from the
executor.

