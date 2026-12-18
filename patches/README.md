# Patches for Rosemary

Rosemary is the macOS compatibility layer Runt uses. These patches make it run
Roblox, the Opiumware executor and the Opiumware UI.

They are split by feature so each change can be reviewed, tested, and proposed
upstream independently. Apply them in the order listed in `series`. Runt embeds
this patch series, so building patched Rosemary applies them for you.

The patches in this series came from Briar. They are carried in
Runt under GPL-3.0-or-later; see `LICENSE`.

```bash
git clone https://github.com/microlift/rosemary
while IFS= read -r patch; do
    git -C rosemary apply "$PWD/patches/$patch"
done < patches/series
```

Vanilla Roblox needs none of these. The executor and UI need the whole series.
Runt pins the source build to
`119d8950c2b66a16b1a23a53c400736e70adf77d`; the series is rebased and tested
against that commit. Override it with `--rosemary-ref` when rebasing.

| Patch | Feature |
| --- | --- |
| `rosemary-security-securetransport.patch` | `SSL*` SecureTransport over Rustls with real certificate and hostname verification. `SecTrustEvaluate` uses the host CA bundle, and the `SecPolicy`/`SecTrust` APIs support SSL policies and custom anchor pinning. Adds the Rustls dependencies. |
| `rosemary-security-session-options.patch` | `SSLSetALPNProtocols`, `SSLSetPeerID` and `SSLSetSessionTicketsEnabled`. ALPN is applied to the per-connection Rustls configuration; session IDs and tickets are accepted as no-ops. Chain and hostname verification are unchanged. |
| `rosemary-corefoundation-extras.patch` | `CFArrayGetValues`, `CFErrorCreate`, and the `CFUserNotification` creation/alert entry points. |
| `rosemary-foundation-urlsession.patch` | `NSHTTPURLResponse -initWithURL:statusCode:HTTPVersion:headerFields:`, `-HTTPBodyStream`, and the boxed-content initializer it uses. |
| `rosemary-foundation-fast-enumeration.patch` | Fills the fast-enumeration mutation guard even when a dictionary has no keys left. |
| `rosemary-foundation-data-deallocator.patch` | `NSData -initWithBytesNoCopy:length:deallocator:`, copying the bytes. The block's timing is corrected to dealloc by `rosemary-foundation-nocopy-data-release.patch`. |
| `rosemary-foundation-nocopy-data-release.patch` | Releases a `freeWhenDone:YES` buffer, and one handed to `CFDataCreateWithBytesNoCopy` or a `CFString...NoCopy` constructor with a malloc allocator, when the object is deallocated, not when the constructor returns. It also defers the `-initWithBytesNoCopy:length:deallocator:` block. Keeping the buffer alive until then matches Apple and stops wry's custom-scheme handler (which also drops its response body) from double-freeing and aborting the UI. |
| `rosemary-foundation-block-timers.patch` | `+[NSTimer timerWithTimeInterval:repeats:block:]` and `+[NSTimer scheduledTimerWithTimeInterval:repeats:block:]`. The block is copied, runs with the timer as its argument on the main run loop, and is released with the timer; a timer's target, user info and block are released in `-dealloc`. Apple's block form is what programs use to queue work on the main thread without a target and selector. |
| `rosemary-foundation-cookie-activity-globals.patch` | `NSHTTPCookieMaximumAge` (`"Max-Age"`) and `NSUserActivityTypeBrowsingWeb`. |
| `rosemary-foundation-response-header.patch` | `NSHTTPURLResponse -valueForHTTPHeaderField:`, so the custom-scheme bridge can read a handler's `Content-Type`. |
| `rosemary-foundation-abstract-classes.patch` | Declares `NSAppleScript`, `NSUserNotification`, and `NSUserNotificationCenter` as inert bindable classes. |
| `rosemary-appkit.patch` | CGEvent scroll/location setters, CGWindow/screen-capture entry points, `NSTextInputClient`, `NSImageName*`, `CATransaction`, and the window-background move property. |
| `rosemary-appkit-tao-activation.patch` | The modern no-argument `NSApplication` calls TAO sends (`activate`, `deactivate`, `isHidden`). The older `hide:`/`unhide:`/menu/About methods already exist in the AppKit crate. |
| `rosemary-appkit-about-options.patch` | The `NSAboutPanelOption*` string globals, matching the keys `about::about` reads. |
| `rosemary-appkit-visual-effect-corner-radius.patch` | `NSVisualEffectView`'s `cornerRadius` property, which Tauri's window-effects path sets. |
| `rosemary-appkit-menu-tracking.patch` | `NSMenu -cancelTracking` / `-cancelTrackingWithoutAnimation`, accepted as no-ops because menus are not driven by an AppKit tracking loop. |
| `rosemary-applicationservices-accessibility.patch` | `AXIsProcessTrusted`, `AXIsProcessTrustedWithOptions`, and `kAXTrustedCheckOptionPrompt`. |
| `rosemary-coreservices-systemconfig.patch` | The `SCDynamicStore` surface, `LSCopyApplicationURLsForBundleIdentifier`, and the SystemConfiguration framework row. |
| `rosemary-carbon-hotkeys.patch` | `RegisterEventHotKey`, `UnregisterEventHotKey` and `GetEventParameter`. Registration fails cleanly instead of faulting, so Tauri's global-shortcut plugin logs its failure and the UI continues. |
| `rosemary-corevideo-metal.patch` | `CVMetalTextureCache` creation/lookup, the pixel-buffer class accessor, and the Metal texture key constants. |
| `rosemary-darwin-fs.patch` | `fclonefileat`, implemented as a complete copy with Darwin's flags and `...at` semantics. |
| `rosemary-webkit-tauri.patch` | `WKURLSchemeHandler`, the custom-scheme task machinery, `-loadHTMLString:baseURL:`, and the `tauri://` URL mapping Tauri's IPC scope needs. |
| `rosemary-webkit-media-autoplay.patch` | `WKWebViewConfiguration`'s `mediaTypesRequiringUserActionForPlayback` getter/setter, which wry calls while creating every Tauri window. The value is stored; WebKitGTK keeps its own autoplay gesture policy. |
| `rosemary-webkit-wry-view-setters.patch` | The cosmetic `WKWebView` setters wry calls (`allowsLinkPreview`, magnification, inspectable, opaque, wantsLayer, under-page background and background colour). They are accepted and ignored. |
| `rosemary-webkit-bundle-path.patch` | Resolves `tauri://` pages against `+[NSBundle mainBundle]`'s bundle path when the runtime itself lives outside the prefix, so a custom-scheme page's relative resources use the right `.app` (`MacSploit.app`, not a hard-coded `Opiumware.app`). |
| `rosemary-webkit-gtk-scheme-handlers.patch` | Registers every guest `WKURLSchemeHandler` scheme with WebKitGTK and answers subresource requests through it. This is what loads a Tauri frontend's CSS/JS when the assets are embedded in the binary rather than extracted under `_up_`. Also forwards the response `Content-Type`. |
| `rosemary-webkit-scheme-tasks.patch` | Answers a custom-scheme request from the guest's handler whether it answers during `-startURLSchemeTask:` (wry) or later, from the main thread or a worker thread, keeping the GTK request referenced until `-didFinish` or `-didFailWithError:`. Takes the served body copy once, in `-didFinish`, instead of leaking a copy per `-didReceiveData:` chunk, and releases a task's `NSURLRequest` and GTK request with the record. |
| `rosemary-webkit-keyboard-focus.patch` | Applies a keyboard-focus request that arrives before GTK has committed its toplevel. The request used to find no window and be dropped, so a Tauri page took clicks but no keys until a popup (a context menu) happened to refocus it. |
| `rosemary-objc-classlist.patch` | `objc_getClassList` and `objc_copyClassList`. |
| `rosemary-objc-runtime-extra.patch` | `class_addIvar`, `class_addProtocol`, `ivar_getTypeEncoding`, and `objc_disposeClassPair`. |
| `rosemary-cxx-exceptions.patch` | The `___objc_personality_v0` / `_OBJC_EHTYPE_id` data imports and libobjc exception records for images without a C++ runtime. |
| `rosemary-initializer-order.patch` | Runs image initializers in dependency order instead of reversing the breadth-first image list. MacSploit links libc++ and a payload that also links libc++; the old order ran the payload's constructors before libc++ initialized `std::cout`. |
| `rosemary-near-image-placement.patch` | Places later PIE images and `mach_vm_allocate` results in the main executable's 4 GiB window, as dyld does. A hook engine writes 32-bit relative jumps from the main image to its dylibs and trampolines, which a host `mmap` address in the `0x7f...` range cannot reach. |
| `rosemary-chkstk-import-alias.patch` | Resolves both the standard `___chkstk_darwin` and the four-underscore `____chkstk_darwin` stack-probe imports used by some compiler-built dylibs. |
| `rosemary-kern-not-supported.patch` | Names Mach error 46 (`KERN_NOT_SUPPORTED`) instead of reporting it as an unknown error code. |
| `rosemary-thread-suspend-trace.patch` | With `ROSEMARY_TRACE_THREAD_SUSPEND=1`, logs `thread_get_state` targets and `thread_suspend` signal/acknowledgment progress without changing suspension behavior. |
| `rosemary-thread-suspend-blocked-signal.patch` | Detects Linux threads that block Rosemary's private suspend signal and returns `KERN_FAILURE` instead of waiting forever for an acknowledgment. |
| `rosemary-websockets.patch` | Darwin's `F_SETNOSIGPIPE` / `F_GETNOSIGPIPE` fileglob behaviour, including pipes. This gets `WebSocket.connect` past `SelectInterruptPipe::init()`. |
| `rosemary-copyfile.patch` | `copyfile_state_alloc`, `copyfile_state_free`, `copyfile_state_get` and `fcopyfile` shims. Copies data, mode and times, reports `COPYFILE_STATE_COPIED`, and falls back from clone requests. This closes the last imports in `libOpiumware.dylib` and the UI. |
| `rosemary-render-scale.patch` | `ROSEMARY_RENDER_SCALE` (fraction like `0.67`) scales the CALayer `contentsScale` getter so the guest sizes its render targets smaller itself; the presenter blits back up, with `ROSEMARY_PRESENT_FILTER=nearest` selecting nearest-neighbour instead of the default linear filter. |
| `rosemary-metal-present-after-minimum-duration.patch` | `-[MTLCommandBuffer presentDrawable:afterMinimumDuration:]` on both the Vulkan-backed and native command-buffer classes, forwarding to the untimed present like `presentDrawable:atTime:`. Without it, clients that take the frame-pacing present path (Roblox 0.749) die on an unrecognized selector about two seconds after launch. |

## Testing

From a Rosemary checkout with the series applied:

```bash
nix --extra-experimental-features 'nix-command flakes' build path:.
cargo test -p darwin --lib f_setnosigpipe
cargo test -p darwin --lib copyfile
cargo test -p darwin --lib kern_not_supported_has_its_xnu_name
cargo test -p darwin --lib mach_allocations_follow_the_anchor
cargo test -p machish --lib initializers_follow_dependency_edges
cargo test -p machish --lib later_images_follow_the_first_window
cargo test -p security --lib
rosemary --analyze /path/to/libOpiumware.dylib
```

With `rosemary-copyfile.patch`, `libOpiumware.dylib` and the Opiumware UI both
report **0 unbound** imports. `--analyze` still lists never-read data imports
(`_NSApp` and window notifications) as ABI refusals; those are not missing
symbols. The executor now passes the full Myriad suite; any future mismatch is
executor-side, not a missing Rosemary API slot.

See [`UPSTREAMING.md`](UPSTREAMING.md) for the PR-sized split, upstream order,
accuracy markers and Rosemary's contribution rules.
