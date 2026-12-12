# Upstreaming the Runt patch series

Runt carries a downstream patch series because the Opiumware payload needs APIs
Rosemary does not have yet. Many of these are general compatibility fixes and
belong upstream. This document turns the series into reviewable PR-sized pieces.

Rosemary is a Proton-like project: behavioral compatibility first, then coverage
and performance. Do not send the whole series as one PR.

## Policy and process

- Read `AI_TOOL_POLICY.md` before submitting. A human reviews and owns every
  change. Never add an AI or tool as a co-author. `Assisted-by:` is optional.
- Do not let an agent open the PR or post review comments. The human contributor
  submits and answers review.
- Do not use AI for issues labeled `good first issue`.
- Coordinate large changes in the Discord `#rosemary-devs` channel before
  finalizing a PR. This applies to SecureTransport, WebKit, Metal, and large
  AppKit/Foundation changes.
- Keep commits narrowly scoped and imperative: `darwin: add copyfile shims`,
  `security: use host trust anchors`.
- Rebase each PR on current `main`; drop a patch if upstream already has it.
- Run `cargo fmt --check`, the relevant `cargo test`, and `cargo clippy` before
  asking for review.
- Include the verification command and the guest/reproducer that needs the API.

## Suggested PR order

| Order | Patch | Proposed PR title | Readiness | Notes |
| --- | --- | --- | --- | --- |
| 1 | `rosemary-copyfile.patch` | `darwin: add copyfile and fcopyfile shims` | Ready | Standalone; applies to clean `main`; `cargo test -p darwin --lib copyfile`; formatted. |
| 2 | `rosemary-websockets.patch` | `darwin: honor F_SETNOSIGPIPE and F_GETNOSIGPIPE` | Ready | Has a focused unit test. |
| 3 | `rosemary-darwin-fs.patch` | `darwin: implement fclonefileat` | Small review | Mark the copy-instead-of-clone behavior `FIXME (ACCURACY)`. Consider `FICLONE` first, copy fallback. |
| 4 | `rosemary-foundation-fast-enumeration.patch` | `foundation: return the mutation guard for empty dictionaries` | Ready | Small and self-contained. |
| 5 | `rosemary-objc-classlist.patch` | `objc: add objc_getClassList and objc_copyClassList` | Ready | Check whether current `main` already has it; drop if so. |
| 6 | `rosemary-objc-runtime-extra.patch` | `objc: add class_addIvar, class_addProtocol and friends` | Ready | Pair with ObjC runtime tests. |
| 7 | `rosemary-cxx-exceptions.patch` | `objc: publish ___objc_personality_v0 for C++-less images` | Needs maintainer review | Explain the `_OBJC_EHTYPE_id` vtable requirement and the unwind path. |
| 8 | `rosemary-foundation-urlsession.patch` | `foundation: add NSHTTPURLResponse init and body-stream accessors` | Mostly ready | Mark dropped HTTP version and nil body stream `FIXME (ACCURACY)`. |
| 9 | `rosemary-corefoundation-extras.patch` | `corefoundation: add CFError, CFArray and notification entry points` | Split | Prefer one PR per API family if review gets large. |
| 10 | `rosemary-appkit.patch` | `appkit: add text input, event and window APIs` | Split | Separate `NSTextInputClient`, `CGEvent`, `NSImageName*`, `CATransaction`, and window properties. Mark no-op transactions. |
| 11 | `rosemary-applicationservices-accessibility.patch` | `applicationservices: add AXIsProcessTrusted` | Small review | Returns false and shows no prompt; mark `FIXME (ACCURACY)` or hold until a TCC-like store exists. |
| 12 | `rosemary-coreservices-systemconfig.patch` | `coreservices: add SCDynamicStore` | Experimental | Current implementation is an empty store. Upstream may prefer a real Linux-backed reachability implementation. |
| 13 | `rosemary-corevideo-metal.patch` | `corevideo: add CVMetalTextureCache` | Coordinate first | Current texture is the pixel buffer, not a real Metal texture. Metal maintainers should review the approach. |
| 14 | `rosemary-security-securetransport.patch` | `security: add SecureTransport over Rustls` | Coordinate first | Large. Split the connection/API surface from trust policy. |
| 15 | follow-up | `security: use host trust anchors and honor anchor policies` | Ready after 14 | Our current trust corrections: host CA bundle, `SecTrustSetPolicies`, anchor pinning. |
| 16 | `rosemary-webkit-tauri.patch` | `webkit: add WKURLSchemeHandler and custom-scheme tasks` | Coordinate first | Split the Tauri `_up_` URL mapping into a separate, clearly app-specific PR or keep it downstream. |

## Runt-specific pieces to keep downstream

- The `tauri://` mapping from `file://<bundle>/Contents/Resources/_up_/...`.
  It exists for this runtime's Tauri frontend, not for macOS WebKit semantics.
- Any executor-specific behavior, Roblox-specific workarounds, or payload names.
- The `_copyfile` avoidance in Runt itself (Runt patches the Mach-O directly).

## Accuracy markers to add before upstreaming

Rosemary asks for `FIXME (ACCURACY): ...` on deliberate shortcuts. The current
series needs these markers in:

- `crates/darwin/src/clonecopy.rs`: clone is a full copy, not COW/APFS.
- `crates/darwin/src/copyfile.rs`: ACL/xattr, MOVE/UNLINK, EXCL/NOFOLLOW,
  quarantine, and forced-clone paths. (Already marked.)
- `crates/applicationservices/src/lib.rs`: trust is always false; no prompt.
- `crates/coreservices/src/systemconfig.rs`: empty store, no notifications.
- `crates/corevideo/src/lib.rs`: texture cache passes the pixel buffer through.
- `crates/appkit/...`: `CATransaction` begin/commit no-ops and recorded-only
  event setters.
- `crates/foundation/src/urlsession.rs`: nil `HTTPBodyStream`; dropped HTTP
  version.
- `crates/security/src/trust.rs`: ignored OCSP/network fetch, no `CFError` from
  `SecTrustEvaluateWithError`, basic policy for revocation.
- `crates/security/src/securetransport.rs`: Rustls differences from
  SecureTransport (client certs, resumption, ALPN, error details), if unsupported.
- `crates/foundation` abstract classes: inert `NSAppleScript` and notifications.
- `crates/webkit`: the `_up_`/`tauri://` mapping.

Use `FIXME (ACCURACY): <what is inaccurate and why>` rather than `TODO` or
`stub`.

## Verification recipes

```sh
# PR 1
git clone https://github.com/microlift/rosemary
git -C rosemary apply ../patches/rosemary-copyfile.patch
nix develop --command cargo test -p darwin --lib copyfile
nix develop --command cargo fmt --check

# PR 2
nix develop --command cargo test -p darwin --lib f_setnosigpipe

# Security follow-up
nix develop --command cargo test -p security --lib
```

For guest reproducers, attach the smallest Mach-O or project that imports the
API. For UI changes, include a screenshot or a short trace.

## What upstream will likely reject

- Silent approximations of Metal or AppKit behavior.
- App-specific hacks that are not documented as such.
- A giant series with unrelated APIs.
- Changes that weaken TLS or certificate verification.
- Anything submitted without a human reviewer understanding the change.

## Current status

- `rosemary-copyfile.patch` is the first ready PR candidate. It applies to
  pristine `main`, is `rustfmt` clean, and has a passing unit test.
- The trust-anchor corrections are ready as a follow-up to SecureTransport.
- The remaining series is ordered above by review size and risk.
