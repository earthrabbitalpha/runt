## Current compatibility state (as of 2026-12)

> Pin note (2026-12-27): the default client pin in `config.rs` is now
> `version-946bb971ab374656` (SHA-256 `20cf49ec…`), matching the vendor
> install script's updated DYLIB and UI payloads. Its `libmimalloc.3.dylib`
> has 3230 bytes of header padding (88 needed for `LC_LOAD_DYLIB`), so the
> Mach-O patch applies; runtime script execution on this build still needs
> a graphical check. Previously the pin was 0.749.0.7491426
> (`version-b1d67a8b6a484cff`, SHA-256 `f1840283…`), where the 8390 listener
> opened and leave→rejoin survived, but script execution did not complete
> with the then-current payload (see below).

The executor results below were measured with the current Opiumware v3 payload
on the 0.748.0.7481526 client, which remains the default pin: it follows the
version in Opiumware's own install script (`version-445548190fe44ee2`), the
build the dylib's offsets are made for. (0.749.0.7491426 was tested as an
alternative: leave→rejoin survives there and the 8390 listener opens, but
script execution goes nowhere — the execution hand-off reads wrong fields.
On 0.748, leaving a game and joining another in the same process crashes the
whole client in libOpiumware's DataModel teardown on every attempt (a stale
previous-session `lua_State`/container dereference). Until the vendor
updates either build's handling, the vendor pin wins: scripts work, and
relaunching between games is the workaround.) Earlier results were collected
on the 0.745.0.7451137 client. On the 0.746 production build the dylib loaded
but the executor never started its 8390-8420 listener, and Opiumware's UI
reported that it could not find an instance. That history is why the default
client stays pinned.

myriad.tools suite: **141/141 checks pass (100%)**, report
<https://myriad.tools/view/s/ad2d2a3623>. Executor reported as
`OpiumwareMac` v3.0.0, 18.55s total. Every category passes, including the
previously failing `getactors`, `firesignal`, `getconnections`, `cloneref`,
`getcallbackvalue`, `WebSocket.connect`, `gethiddenproperty`,
`getrendersteppedlist` and `sethiddenproperty` groups.

### WebSocket callbacks and engine-event hand-off

This was previously the known integration gap: WebSocket handshake, TLS, send,
receive and close all worked, but the payload's frames were read and then
dropped before reaching the Lua thread, and `getconnections`, `firesignal`
`:Once` and `getcallbackvalue` shared the same hand-off symptom. The v3 payload
plus the current patch series closes it: the `connect`/`message`/`close` group,
the actor signal paths and `getconnections` all pass in the 100% run above.

The underlying path is the payload's `Structures::LiveThreadRef` / `ReceiveJob`
hand-off in `libOpiumware.dylib`, which queues a job onto the script's live Lua
thread. Do not "fix" any regression here by stubbing TLS, the socket layer or by
making WebSocket receive synchronous: the wire side was already correct.

Vanilla Roblox (the `runt-roblox-vanilla` launcher, pristine
`RobloxVanilla.app`) works on stock Rosemary 0.5.0.

The executor (`runt-roblox`, patched `Roblox.app` + `libOpiumware.dylib`)
works when Rosemary is built with the whole `patches/series` applied:

- The old 15-unresolved-import gap is closed.
- With `rosemary-copyfile.patch`, `libOpiumware.dylib` and the UI both report
  **0 unbound** imports. The shim implements `copyfile_state_alloc/free/get`
  and `fcopyfile`; it copies data, mode and times, reports
  `COPYFILE_STATE_COPIED`, and treats ACL/xattr requests as no-ops.
- Verified: a 60-second run reaches Luau execution and Roblox's HTTP/WebSocket
  servers with zero "import nothing satisfied" faults. Before the patch it
  crashed within ~2 seconds.

The startup line `import hook __dyld_get_image_name failed for this image 0:
46` is not, by itself, a crash: it reproduced on a working Ryzen 9 5950X run,
which continued into Roblox's HTTP/WebSocket startup. Mach error 46 is
`KERN_NOT_SUPPORTED`; `rosemary-kern-not-supported.patch` gives it that name
instead of printing “unknown error code”. If a user's process exits there, the
actual signal or crash backtrace is needed to identify the later failure.

With `patches/rosemary-websockets.patch` applied too, the executor's HTTP client
gets past select-interrupt creation: `fcntl(F_SETNOSIGPIPE)` succeeds on the pipe
instead of returning `EINVAL`, so `WebSocket.connect` no longer fails with
`SelectInterruptPipe::init() failed ... Invalid argument`. `F_GETNOSIGPIPE`
reports the recorded flag, and a write to a closed `F_NOSIGPIPE` pipe returns
`EPIPE` without raising `SIGPIPE`; a unit test covers that path.

The Opiumware UI (`runt-ui`) also works on the same patched build: the real window
comes up, the async Tauri frontend runs, and the run needs no special
environment. Every import of `Opiumware`'s Mach-O resolves,
`___objc_personality_v0` included.

The patch adds:

1. `crates/security/src/securetransport.rs`: SecureTransport `SSL*` over
   Rustls, with real chain + hostname verification, host callback pumping, and
   `errSSLWouldBlock`. Never disables verification.
2. `crates/security/src/trust.rs`: `SecPolicyCreateSSL`,
   `SecTrustEvaluateWithError`, `SecTrustSetOCSPResponse`,
   `SecTrustSetNetworkFetchAllowed`, `SecTrustSetAnchorCertificates` (custom
   anchors plus system roots, with `SecTrustSetAnchorCertificatesOnly` for
   exclusive pinning), `SecTrustSetPolicies`, plus chain getters. Evaluation
   verifies against the host CA bundle, the same anchors
   `SecTrustCopyAnchorCertificates` reports, not a bundled Mozilla root list.
3. `crates/rosemary/src/objc/dispatch.rs`: `objc_getClassList` /
   `objc_copyClassList` loader entries (supersedes
   `patches/rosemary-objc-classlist.patch`).
4. CoreVideo Metal texture cache, `CATransaction`, Accessibility
   (`AXIsProcessTrusted*`), `CFErrorCreate`, `CFUserNotificationDisplayAlert`,
   `CGEventCreateScrollWheelEvent`/`SetLocation`/`SetDoubleValueField`,
   `NSApplicationDidHide/UnhideNotification`, `NSImageName*`, `CGWindow*` keys,
   `kCVMetalTextureUsage`, `___NSDictionary0__struct`.
5. WebKit/Tauri support: `NSTextInputClient` protocol, `NSTextInputContext
   initWithClient:`, `WKWebViewConfiguration setURLSchemeHandler:forURLScheme:`
   plus `urlSchemeHandlerForURLScheme:`, `WKURLSchemeTask`, `loadHTMLString:baseURL:`,
   `-HTTPBodyStream`, `NSAppleScript`/`NSUserNotification*` classes, and the
   SystemConfiguration dynamic store.
6. The Opiumware UI's own needs: `dictionary_enumerate` returning the mutation
   guard on empty answers, `-[NSHTTPURLResponse initWithURL:statusCode:HTTPVersion:headerFields:]`
   plus `corefoundation::boxed::place_contents`, `isMovableByWindowBackground`,
   `publish_personality` writing every `___objc_personality_v0` slot so
   C++-less images resolve the last import and can unwind into a `@catch`, and
   `WKWebView -URL` reporting the `tauri://` scheme for pages served from a
   bundle's `_up_` directory so Tauri's IPC scope accepts the window.
7. `crates/darwin/src/copyfile.rs`: `copyfile_state_alloc/free/get` and
   `fcopyfile`, including `COPYFILE_STATE_COPIED`, data/mode/times copying and
   clone fallback. This is the last import gap for the executor and UI.

