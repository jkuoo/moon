# Moon quality-of-life checklist

Windows verification on 2026-12-26. Checked items describe the specific local test or review performed. Open boxes identify outstanding live checks or partial features. See [usage instructions](README.md#conversation-tools).

## Conversations

- [x] Tested prompt previews and jumping across a synthetic conversation, including a provider boundary in the automated test. A card shows the user prompt above a short, locally extracted reply.
- [x] Saved two bookmarks using the preview ribbon. Tested next, wraparound, chat isolation, restart, removing one and reopening. Persistent state contains IDs only.
- [x] Visually checked uniform resting ticks, including saved and current prompts. Tested hover expansion, return to idle, transparent bookmark button states, toggling and next-bookmark navigation through the Luau callbacks. Windows blocked the final live hover check with `failed to activate captured window`.
- [x] Used Ctrl+F to find repeated matches in a conversation.
- [x] Tested inline local follow-ups at 890 and 1100 pixels. Verified that Tab inserts the visible sentence without sending, typing hides it, and Escape dismisses it. Checked suggestion restoration on cold start.
- [x] Checked attachment and send controls on Windows, including enabled and disabled send. Tested bounds and arrow symmetry at four control sizes.
- [x] Exercised archive reversal, grouped deletion cancellation and eight-second expiry with simulated timers. Tested setting and clearing a colored chat marker.
- [x] Checked General and Notifications in the running app. Reviewed existing pin dragging, double-click rename, Markdown copy, appearance controls and provider toggles. General adds spacing, sidebar plugin shortcuts and focus mode.
- [x] Ran the Windows completion chime playback test explicitly. The test exercises playback without changing the system volume.
- [ ] Repeat drag reorder, rename, clipboard and layout checks end to end. The shortcut switch groups plugin pages. There is no individual per-shortcut selector.

## Usage

- [x] Tested local dates and preservation of undated lifetime totals. Verified provider, model, project and account grouping with fixtures. Tested reported Claude and Codex counts.
- [x] Checked output speed and first-text latency against synthetic usage. The period picker offers today, rolling 7 and 30 calendar days and lifetime.
- [x] Reviewed the optional blended input/output rates and selected-period warning. Usage shows reported quota percentages and reset times when available.
- [ ] Compare reset behavior and performance timing with real provider events. Estimates do not include provider-specific discounts.

## CLI and computer use

- [x] Ran a terminal session with current directory startup, model picker, status changes and fuzzy chat matching. Exercised fork, rewind and checkpoint on sample data.
- [x] Ran doctor and verified rejection of a missing installer. Windows release checks are covered below.
- [x] Verified the Windows MCP server handshake, tool discovery, malformed text rejection and refusal to input without a prior image. Computer use defaults to enabled for a local Windows installation with the bundled CLI. Disabling or removing the server persists after restart.
- [x] Launched the packaged engine on an isolated profile, checked that exactly one bundled server was enabled, disabled it, restarted, re-enabled and removed it, then restarted again. Verified the installed switch and the Settings search result on Windows 11.
- [x] Checked frosted glass build and API detection, the system transparency override and restoring the saved preference. Windows 10 coverage uses simulated build numbers.
- [x] Verified the Settings gear remains fully visible before, during and after Settings at three window sizes.
- [ ] Exercise a live provider’s supported /compact, installed chat handoff with /desktop, approved window capture/input and an installer run on a clean machine. No computer-use consent dialogs were accepted by the test automation.

## Windows release updates

- [x] Tested numeric version ordering, draft and prerelease rejection, asset name and origin, size and digest validation, interrupted downloads, cache tampering, cancellation, CLI locks and idle-exit behavior.
- [x] Compiled the Inno Setup preflight and used fixtures to verify locks on the desktop, CLI, engine and both tools. Verified that 1.0.0 can upgrade to 1.1.0 and an equal version is skipped.
- [x] Upgraded an existing Windows 11 installation with the unattended installer switches. All 1,608 application files matched staging, the same chat count was visible and the installed CLI resolved on a refreshed user PATH. Verified the About search result and persistent opt-out.
- [ ] On a future release, check the full unattended upgrade from a registered 1.1.0 installation with a real newer release. Check that a busy chat defers the install, then let an idle exit finish it.

## Resources

- [x] Kept capped composer width stable while the opening animation settles. Repeated the two 5,000-line draft tests with and without inline chips. The plain draft averaged 19 script calls per key, down from 269, matching a 20-line draft.

- [x] Reviewed geometry reuse, focus event handling, virtualized messages and rail, deferred model catalog loading and idle provider cleanup.
- [x] Tested file rewind and bounded checkpoints. Automatic rewind saves changes only, with a default per-chat limit of 512 MiB. It still scans eligible files to detect external edits.
- [x] Six-second idle sample before the bookmark addition on this PC, with a synthetic chat open, measured 204 MiB window and 37 MiB engine working sets, about 0.02% combined system CPU. This is a spot check.
- [ ] Profile a large repository and long-running tools. Full incremental filesystem tracking and a fully event-driven terminal remain open. Active terminal turns still sample status.

## Reproduction

- [x] 279 workspace tests passed. Ran Cargo formatting and Clippy on moon with warnings denied.
- [x] 175 selected native desktop tests passed in the 1.1.0 release build. The sound test and live GitHub check are separate from this count.
- [x] 11 focused Rust library checks and 8 Moon integration tests passed. Prepare both bundled plugins before running the integration tests.
- [x] Passed the Luau fixture tests, compilation of changed views and Windows package verification.

From the workspace run `cargo test --workspace --locked` and `node moon/qol.test.js <prepared-source> [luau-executable]`. The local fixture run used a Luau interpreter built with mlua. Run the engine checks in the prepared tree as described in the README. Use a scratch profile for all mutation tests.
