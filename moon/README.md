# Moon

[Download Moon for Windows x64](https://github.com/jkuoo/moon/releases/latest) from GitHub Releases. Finish active work and close Moon before running the installer. Upgrades use the existing Moon installation and profile. The installer is unsigned.

## Updates on Windows

Moon 1.1.0 and later support automatic updates for the installed desktop and its bundled CLI. If you have 1.0.0, run the latest installer once. Your chats and preferences stay in their existing profile.

- **Settings → About → Automatic updates** is on by default. After startup, Moon checks the latest stable release on [jkuoo/moon](https://github.com/jkuoo/moon/releases) about every 30 minutes. The check sends no chats, account information or project paths.
- Moon downloads a newer installer in the background and checks its length and SHA-256 against GitHub's release metadata. This trusts the repository's release publishers and GitHub over HTTPS. The installer has no Authenticode signature.
- A green icon beside the right panel button shows update activity. Once the installer is verified, Moon shows a notification and a restart icon. Choose **Restart to update** from either place or from **Settings → About**. Moon checks that chats are idle and the CLI is closed, then installs and reopens. Dismissing the notification leaves the icon available. If you close Moon normally, the update installs on an idle exit and the app stays closed. Moon confirms the installed version on launch.
- **Check now** works with automatic updates off. Choose **Download** for a one-time install on exit, or **Cancel update** before closing. Turning off automatic updates cancels an automatic download or pending install. Portable builds offer a release check and a GitHub link.

## Moon in the terminal

Open a terminal in your project and type `moon`. The Windows installer offers to add Moon’s `bin` folder to your user PATH. Reopen the terminal after installation. For a portable build, run `bin\moon.exe` directly or add its directory to PATH.

The moon animates while the welcome screen is idle. The first message or command returns to normal terminal scrollback. Run `moon --preview 72` for a single sample frame without connecting to the engine. Set `MOON_NO_ANIMATION=1` for a still moon, `NO_COLOR=1` to disable colors or `MOON_PLAIN=1` for simple line input.

| Command | What it does |
| --- | --- |
| `moon` | Start composing in the current folder without showing saved chat titles. A new chat is created on the first send. |
| `moon chats [filter]` | List chats, including archived ones, and filter by project, title or ID. |
| `moon resume` | Choose an existing chat. Pass a unique ID prefix or exact title to open it directly. |
| `moon providers`, `moon models [provider]` | Inspect enabled providers, active login status and available model IDs. |
| `moon "prompt"`, `moon --model provider/model "prompt"` | Send one message and follow the response. |
| `moon settings`, `moon usage` | Show saved composer preferences or local usage totals. |
| `moon import claude`, `moon import codex`, `moon import devin` | Pick one local chat. Append search terms to narrow the list. |
| `moon import file "path"` | Open a copy of a transcript in a fresh workspace. |

Inside a chat, use `/help` for all commands. Up and Down browse input from the current process. Use `/history 50` for older messages, `/watch` for an active reply, `/queue message` to hold a follow-up and `/stop` to request an interruption. Ctrl+C while following a reply detaches the terminal and lets the engine continue. `/answer LABEL` asks for confirmation before responding to a single-choice question. Answer complex forms in the IDE. Export text with `/export file.json` or `/export file.md` to a new file.

The CLI connects to the local desktop engine and starts it if necessary. The same saved chats, active provider accounts and token totals are available to both clients. New chats read the IDE’s saved model, effort, options, plan and access preferences. Resumed chats keep their original workspace and configuration. Changes made with `/model`, `/effort`, `/option`, `/plan` and `/access` apply to the current chat. The CLI refreshes its chat settings at prompt boundaries and before sending. Global defaults, account management, UI preferences and plugin configuration stay in the desktop app. Terminal input history is in memory only.

Use `cargo build --release --locked -p moon` to build just the terminal client. The development binary expects Moon to be installed in its default Windows location or already running.

## AI instructions

Open **Settings → AI Instructions**, choose where a rule applies, then select **Save instructions**. To remove it, clear the text and save. **Revert** discards unsaved changes in the editor.

| Scope | Applies to |
| --- | --- |
| Global | Every provider on this device, including local models |
| Provider | All accounts and models from one provider |
| Project | One folder and its subfolders, across providers |

Moon combines the three scopes on the next turn. For conflicts it asks the model to prioritize project instructions, then provider instructions, then global instructions. When saved folders overlap, the closest folder wins. Instructions are preferences. Existing tool permissions and approval checks still apply.

The IDE and Moon CLI use the same engine profile. On Windows, settings live in `%LOCALAPPDATA%\Moon\ai-instructions.json`. Each scope holds up to 4,000 UTF-16 code units. The local agent adds preferences to its system prompt alongside the working folder's `AGENTS.md`. Claude Code supports appended instructions and Codex accepts developer instructions. For agents without a dedicated instruction channel, including Devin, Moon sends the preferences as context with a regular prompt. A provider can retain earlier context after an edit. Avoid entering secrets.

## Chat controls

- In **Settings → Account switching**, select **Choose backups** before enabling a provider, or edit its rows while switching is on. Each login has its own **Next account**. For example, set Work to Personal, then set Personal to **Stay on this account**. A named backup is the only login Moon will try. If it is unavailable, Moon leaves the active login alone.
- **Automatic** prefers the login with the most quota left in its tightest active window. Ties follow saved order after the current account. Unknown quota comes last. Moon skips known exhausted, signed-out and unswitchable logins and keeps provider groups separate.
- A switch changes the provider default on this device. Moon waits for active chats and approvals, then rechecks the login and choice. A pinned chat stays pinned. Retry interrupted messages manually to avoid repeating tool actions. Claude API key fallback in **Providers** is a separate per-request setting.
- **Settings → General → Start Moon at sign-in** opens the installed desktop app when you sign in to Windows. The switch controls the current Windows account. If Windows also disabled Moon under Settings → Apps → Startup, enable it there.
- **Restart recovery** runs whenever Moon's engine opens. It automatically continues eligible replies interrupted in the past 12 hours. Each system reboot resets the recovery count, so the same task can span multiple reboots. If the engine keeps crashing during one boot, Moon pauses after three consecutive recovery attempts. Fresh provider sessions receive recent text, partial progress and selected tool context. Stopped or finished work stays stopped, and chats that were waiting for your input need a new message. Recovery cannot restore a live terminal process or guarantee that an interrupted command finished. Check the project's state before repeating an action.
- **Activity** keeps working chats in the list by default. Settings → Activity can still move them into a separate Working group.
- **Settings → General → Add to queue / Send now** controls the main and side chat shortcuts during a reply. A fresh profile queues with Enter and sends now with Ctrl+Enter. The choices also include Alt+Enter and Ctrl+Shift+Enter. The two actions always have different shortcuts. Send now uses the same engine path as promoting a queued message. It can interrupt a turn if the agent cannot steer or if the configuration changes. Shift+Enter inserts a newline. The existing Send with setting still controls idle chats.
- **Fork chat** in the sidebar menu creates an independent chat through the latest completed reply. The two chats share the checkout.
- **Edit message** is available when you hover over your own message in the main chat. Revise the text, choose a reply model and click **Save and resend**. You can keep the words and change just the model. Moon replaces the selected turn and everything after it in the same chat. Cancel keeps the original conversation. The editor sends text only and leaves the composer draft alone.
- **Rewind chat** next to Copy removes that prompt, the provider switch immediately before it and the later conversation. Earlier switches remain. Both rewind and edit offer an optional file restore checkbox, initially off. Review the listed paths before enabling it. Moon refuses stale confirmations and conflicting worktree changes. Rewind does not erase provider records, database history, log files or other external effects.
- **Output speed** beneath a reply uses reported output tokens divided by elapsed turn time, including tool waits. A missing measurement leaves the readout blank.
- **Open chats folder** opens `%LOCALAPPDATA%\Moon\Chats`. Completed turns, forks and rewinds update one plain Markdown file per chat. The names use a hash of the chat ID. Treat these as private, generated text copies. The app still loads its local database from `profiles\local\docs.sqlite3` under the Moon data directory. Previous chats appear in the folder when updated. The Markdown exports are for reading. Editing one won't change the chat.
- **Switching models** while a local chat is working stops the current reply and automatically continues in the same chat with the model you pick. This sends recent messages, the partial reply and selected tool context to the chosen provider immediately, subject to size limits. Your draft and queued messages stay separate. An idle chat or one waiting for your input keeps the choice for your next message. Changing effort alone leaves the current reply running.
- **What carries over** includes the shared project files. A model switch starts a fresh provider session. Live tools, private reasoning and original attachments do not transfer. Check the state of interrupted commands before repeating them. Moon uses temporary Codex threads and disables Claude's native transcript persistence. Previously saved provider chats stay in place. Other providers can retain their own records.
- **Devin** uses a separate session store under Moon’s data directory (`provider-sessions/devin/cli`). New Moon runs keep using your usual Devin sign-in. They start from the Moon transcript and leave existing standalone Devin chats alone. Older handoff envelopes are hidden when displaying and importing messages. Long conversations use shorter excerpts from older turns to leave room for the latest request and progress. Providers may still retain their own service records.
- **Edit API key** is in **Settings → Providers → …** for saved local Claude Code, Pi and OpenCode keys. Paste a replacement into the masked field and choose **Save**. The account, active selection, name and custom Claude endpoint stay in place. Standard keys are checked with their provider. Custom endpoint keys get a local format check only. An ongoing reply keeps its existing credentials.
- **SWE-2.1 Ultrafast** uses Devin’s session model and speed controls together. Moon checks that Devin applied Ultrafast before submitting your request. If the session doesn’t offer it, you can refresh the models or choose another speed.
- **Devin sign-in** retries transient status checks and allows up to five seconds for a successful browser login to finish writing its private file.

- **Check API & fallback** is in **Settings → Providers → Claude Code → …** beside a saved local API key. Choose a model or type its exact ID and select **Test model**. This sends a short, potentially billable streaming request to the saved endpoint. It never sends your chat or uses a backup account.
- **Continue failed replies with** lets you select a connected Claude Pro account for that key. Select **Save fallback** to opt in, or **Off** to disable it. On a reported HTTP 429 or 5xx, Moon can switch once per run at a safe tool boundary. It sends the retained conversation and current request attachments to Pro, keeps the model and permissions, and uses Pro quota. Explicitly pinned chats keep their chosen account. A new run still starts with the default account. Check interrupted actions before repeating them.

## Context and usage

- Hover over the ring beside the model in a chat. While a reply is running, Moon shows the most recent provider reading or a waiting message. Some agents report only tokens, only capacity, or neither. The percentage measures the current context, including previous messages.
- Open the model menu in the composer. For Claude Opus 4.8, **Context window** offers 1M and 200K. Other models depend on their provider. **Auto-compact** in Claude Code offers the provider default or an earlier trigger at 60%, 75%, 85% or 90% of the compaction window. The Claude process applies its own limits. This can shorten model context without deleting messages in Moon. The local agent already compacts automatically, with a default threshold of 75%. Other providers handle their own compaction.
- **Settings → Usage** groups recorded input and output by provider, model, account or project. Select Today, Last 7 days, Last 30 days or Lifetime. Periods follow the local calendar. Earlier undated totals appear only in Lifetime.
- Moon saves daily totals and timing samples in `%LOCALAPPDATA%\Moon\token-usage.sqlite3` with provider and model names, a short account ID hash and the project folder name with a path hash. Imports and forks do not add past usage. Rewinding or deleting chats does not subtract tokens. Input includes reported Claude cache reads and writes.
- Output speed, time to first text and quota resets depend on provider reporting. Optional input and output rates estimate costs in USD per million tokens across all models. These estimates omit cache discounts. Set a token threshold to show a warning on the Usage page for the selected period.

## Moving a conversation

- **Settings → Import** lists local Claude Code, Codex and Devin conversations. The first six rows mix recent chats from the available providers. Use the provider tabs, search by title or project, or click **Show more**. Click a chat to open a copy in its original project. **Import chat** on the start page opens the same list. **From file** supports JSONL, Moon JSON or role-labelled Markdown and text files.
- Claude Code lists project transcripts under `~/.claude/projects` and respects `CLAUDE_CONFIG_DIR`. Codex lists rollouts under `~/.codex/sessions` and `archived_sessions`, respects `CODEX_HOME`, and uses `session_index.jsonl` for titles when available. The lists use file modification time. Cloud-only chats are unavailable. The Devin picker reads the active branch from `%APPDATA%\devin\cli\sessions.db`. Browsing and importing leave the originals alone.
- If the IDE’s workspace is missing or unsuitable, or you select a file manually, Moon opens an empty workspace under `%LOCALAPPDATA%\Moon\Imported workspaces` and shows a notice. It never uses a project path supplied in a manual file. The new chat opens in Supervised mode. Imported history can contain untrusted instructions. Review it and choose a model before sending anything. Claude and Devin imports use those providers when recognized. Other files start on Codex.
- Moon imports text only, up to 5,000 messages and 4 MiB of serialized chat data, with a 64 MiB limit per manually selected file. Browsed Claude and Codex histories stream one record at a time with a 64 MiB limit per record. After import, a notification reports skipped unreadable JSON lines. It skips system records, tool calls, attachments and private reasoning. Fresh model sessions get a bounded excerpt, typically up to 80,000 characters.
- Right-click a chat and choose **Export chat**. Use **Moon JSON** for another Moon profile or **Markdown for another IDE** to attach to a new conversation elsewhere. Ask that agent to continue from the file. This does not write to another app’s database or transfer live tools. Markdown headings inside messages can affect re-import, so keep the JSON for accurate message boundaries.

### File rewind limits

Moon compares the project folder at the start and end of new turns. This captures manual and background edits during that interval too. Ignored files, common secret files, linked paths, dependency folders, build output and files outside the project are excluded. A scan can be unavailable for large projects (20,000 files, 128 MiB total or a file over 8 MiB), changed ignore rules, overlapping turns or missing checkpoints. Chat-only rewind remains available. File restore handles creation, deletion and content edits. It cannot undo commits, staged changes, permissions, remote operations or shell side effects in general.

The app stores local preimages of changed files in `moon-rewind` under its data directory. They can contain private project data. Keep this directory private. A chat rewind is not secure erasure.

Moon is an independent build of [Zeron](https://github.com/zeronsh/zeron) (MIT) with its own agent, helper and plugins. Zeron's LICENSE and notices ship in the app, and Settings → About credits the upstream project.

## What is different from Zeron

- Its own name, icon, data folder (`%LOCALAPPDATA%\Moon`), window state (`%APPDATA%\moon`) and port (27754), so it runs beside Zeron.
- The "Local model" agent, `llamactl` and the `local-model` plugin are built in. Nothing to register or approve.
- New chats start in Supervised in the project's own folder. The local agent has no preset model name or model file.
- Moon uses GitHub Releases for updates. Zeron's account, cloud, crash reporting and update services stay disabled.
- Its own links (`moon://`, registered by the installer) and uninstall ID (`E69AD026-3115-4650-BB24-288E3C131839`, the installer's AppId).
- Fixes to Zeron 0.3.32 itself: the approval box kept the first request's text when a second one followed at once (`ui/ds/composer.luau`), and this computer could be taken for a remote one at startup, so its model list never refreshed (`src/chat.rs`). Drop them when a newer Zeron has its own.
- **Local model → Models → Qwen Image 2.1** detects a complete Windows Moon-Image installation under the user profile. Manage it with **Load**, **Unload**, **Restart**, and **Stop**. Opening the title-bar Model card and clicking elsewhere dismisses it.
- Choose **Local model → Qwen Image 2.1** in the chat model picker. Each plain text description starts a local render. Moon shows step progress and embeds the PNG saved in `Pictures/Moon`. Stop cancels the job and keeps the worker available. Unload releases its memory.
- This integration uses the existing `%USERPROFILE%/Moon-Image/control.py`, `moon_image_mcp.py`, sd-server, weights, VAE and LoRA. Install Python 3.11–3.14 in the default user location. No model downloads or changes to those files occur during Moon installation. A switch releases the previous idle local worker. Let active work finish or stop it first.
- The first start opens the centered Moon start page. Existing profiles can reopen the last chat. Local model setup stays in the sidebar. The title bar indicator and floating card only appear after a successful local file check, including any selected image projector.
- `zeron.exe` and the internal names stay, so that a new Zeron release can be taken over with few conflicts.

## Local agent

In the Settings sidebar, choose **Local model** under **Plugins** and set **Tool rounds per message**. Zero, the default, lets the agent continue until it finishes or you press **Stop**. Errors can still end a turn. A positive number sets a cap starting with the next message. Existing explicit caps are preserved. The equivalent setting in `~/.rustharness/config.toml` is `max_tool_rounds = 0` under `[agent]`.

Each model reply requesting tools counts once, even with several calls. Text continuations and context summaries do not count. Permission prompts still apply. A short sequence of tool calls repeated four times triggers a warning in chat. This can happen during intentional polling, so the warning leaves you in control of stopping the task.

In **Local model → Models**, choose **llama.cpp** or **Strata**. Use **Import model** for local files or **Download** to choose a Hugging Face variant. For a split GGUF, select the first shard and keep all shards together. Strata checks compatibility with its own planner. A GGUF supported by llama.cpp may need a different quantization or additional components for Strata.

Choose **Load model** or pick a prepared model from chat. Changing the settings tab alone leaves the current server running. If a turn is active, let it finish or press **Stop** before switching. Moon checks readiness and context before committing the switch. The next message continues in the same chat. **Settings**, **Benchmark** and **Log** manage tuning, measure local performance with synthetic prompts, and show diagnostics. A benchmark uses the current context limit and varies the prompt length.

Moon keeps the active configuration in `~/.rustharness/config.toml`, engine and model preferences in `local-profiles.json` beside it, and Strata control files under `~/.rustharness/strata/`. Downloaded files and imported external files have different removal actions. Check the confirmation text before removing a model.

## Connected accounts on Windows

Use the **Refresh models** arrow beside the provider tabs after connecting an account. Search the model picker by name or provider model ID. Moon keeps distinct Claude versions in the list when discovery returns only a subset. Codex supplies visible models across pages. Devin groups speed and reasoning variants under the model's settings. A listed model may still require access on the selected account. **Choose model** appears when a chat's previous local selection is unavailable. Choose another local model or explicitly select a different provider to continue.

Choose a signed-in account in the model picker for subscription usage. An API key uses separate billing. Moon scopes Claude routing to the selected account and leaves standalone Claude settings alone. The desktop apps can be closed or absent. The provider command-line runtimes still need to be installed through **Settings → Providers** or separately. Windows discovery skips private Codex desktop binaries to avoid interfering with updates.

## Building it

1. Get a copy of Zeron's source at the wanted tag, outside this folder, and put an empty file named `.moon-source` in it.
2. `cargo build --release` in this workspace.
3. `node moon/prepare.js <source>` applies `moon.patch`, `claude.patch`, `runtime.patch`, `fallback.patch`, `instructions.patch` `rotation.patch`, `image.patch` and `title-update.patch`, copies Moon's Rust and Luau modules and the two plugins into place, then runs `rename.js` and applies `paste-navigation.patch` and `reboot-recovery.patch`. The Windows build uses `renderer.js` to prepare a private copy of the locked zgx GPU crate for fractional letter positioning. It reads the pinned Cargo checkout and fetches dependencies if missing. The `--patch-only` editing workflow omits the provider patches so regenerating `moon.patch` keeps them separate.
4. `moon/build.sh <source> <output folder>` from Git Bash. The output folder must not exist yet.
5. `<output folder>\zeron.exe --verify-package` must exit 0.

Repeat steps 3 and 4 after plugin changes. The engine verifies the built-in plugin checksums. Edit the standalone Rust and Luau files under `moon/` here. Their copies in the prepared tree are generated.

Run the Moon-specific tests from the fully prepared tree with `cargo test --locked -p zeron-engine -p zeron-doc -p zeron-harness --lib --test side_chats --test provider_switch moon_`. The integration tests load the bundled account switcher and compile the modified Luau views.

From the prepared `apps/zgx` folder, run `cargo test --locked --features beta --target-dir target --bin zeron-zgx -- moon_account_routes` to check the Account switching page. The test uses simulated accounts to verify the saved choice and the guarded switch request.

To change Zeron's code, use a second copy, so that unchanged files in `<source>` keep their time and aren't built again: `git -C <source> worktree add --detach <copy> HEAD`, put `.moon-source` in it, run `prepare.js <copy> --patch-only`, edit there, save with `git -C <copy> diff --binary > moon/moon.patch`, then run `prepare.js <source>`. A build takes about 5 minutes.

## Making the installer

Run `moon/installer.sh <source> <output folder of the build> <folder for the installer>` from Git Bash. It needs Inno Setup 6 (`winget install JRSoftware.InnoSetup`) and makes `Moon-1.4.0-setup.exe` from `moon.iss`. It installs for one user without administrator rights. Installing and uninstalling end a running Moon. Uninstalling keeps chats (`%LOCALAPPDATA%\Moon`), interface preferences (`%APPDATA%\Moon`) and local model settings (`%USERPROFILE%\.rustharness`).

### Publishing an update

1. Choose a higher three-part Moon version. Update `moon.iss`, the Moon crate version and lockfile, and the Windows resources and About page in `moon.patch`. Keep the engine protocol at the Zeron base version. Staging checks the CLI, About page and both Windows binaries.
2. Build, test, verify the package and run the installer script. Keep installers out of Git. Tag the tested commit `vX.Y.Z` in `jkuoo/moon`.
3. Create a **draft** GitHub release for that tag. Attach `Moon-X.Y.Z-setup.exe` and `Moon-X.Y.Z-setup.exe.sha256`. Check that GitHub reports the installer as uploaded with a matching SHA-256 digest. Keep the installer under 300 MiB.
4. Publish as the **latest stable release** when ready to roll it out. Drafts, prereleases and commits to main alone do not trigger updates. Use a higher version for a correction. Never overwrite a published installer.
5. Run `moon update` and, from the prepared `apps/zgx` directory, `cargo test --release --locked --features beta --target-dir target --bin zeron-zgx -- moon_update::tests::live_github_release --ignored` to check the published installer without executing it.

## Testing beside a real install

Set `ZERON_DATA_DIR`, `APPDATA` and `RUSTHARNESS_HOME` to scratch folders. Closing the window leaves its engine running for a while.

Sending a message starts the configured model server by itself. To test chats without loading a model, point `[provider] base_url` in the scratch `config.toml` at a stand-in server and `[server] exe` at a file that doesn't exist. Nothing runs the plugin's Luau outside the window, so open the page and the card after every change to them.

## Conversation tools

Open **Settings → General → Conversation tools** to change the prompt rail, local suggestions, spacing, sidebar shortcuts or focus mode.

- Hover over a tick to preview your prompt and a brief excerpt of its reply. Click to jump. Click the ribbon inside the preview or Shift+click the tick to toggle a bookmark. The ribbon below the rail cycles through saved prompts in this conversation. All ticks return to the same size when the pointer leaves. Saved prompts keep their accent color. Bookmarks are local to this desktop profile.
- Use **Ctrl+F** to find text inside the chat. Use **Chat marker** on a sidebar entry to label the whole chat.
- The idle composer shows a complete follow-up when one fits. Tab copies it into your draft. Escape dismisses it. Typing your own text hides it. Suggestions use local rules on the latest exchange and make no provider requests.
- Follow-ups appear for specific unfinished work such as a named failing test or a proposed review. Moon leaves the draft empty when it has no clear suggestion.
- Click the text of an in-app notification, drag it sideways, or use its close button to dismiss it. Undo is independent. **Settings → Notifications** controls optional completion and input-request sounds.
- Archive has an eight-second Undo. Moving a chat to Trash saves the original chat in the engine archive with a local expiration record. Open **Settings → Trash** to restore it. New deletions have a 30-day retention period by default. Choose 7, 14, 30, 60 or 90 days for future deletions. Ordinary archives never expire.
- The desktop checks deadlines on startup and hourly while open. If closed at expiry, it checks on the next launch. Permanent deletion uses the engine's existing chat deletion operation, including dependent chats. Exported files, provider records and independent backups are separate. Other clients without this desktop profile's Trash records may show trashed conversations as archived.
- Finished or idle checklists disappear from the composer. Dismiss an active checklist with its close button. Click the microphone to start dictating and the square to stop, or hold the dictation shortcut. Escape or the × cancels. A local speech model previews the latest phrase about every 800 ms when speech is detected. The caption can change. The final pass uses the full recording and inserts it once at the caret. Reduced motion skips the particle trail.

## CLI and Windows controls

Type `/` or `/help` in the interactive editor to browse commands. Type a prefix to filter, use ↑/↓ to select and Tab to fill in the name. Escape dismisses the menu. Enter on a partial name completes it first. The live line shows the current activity, elapsed time and available token stats. Ctrl+C detaches while a reply is running. The conversation stays in Moon.

Run `moon .` from a project. Type `/model` or `/chats` to filter choices. Set `/status full`, `/status minimal` or `/status off`. Use `/desktop` for the current installed-profile conversation. `moon doctor` checks the connection. `moon update` checks GitHub. `moon update PATH` prompts before launching a local installer that you trust.

- `/fork` makes a separate chat. `/rewind` previews removal from the selected prompt onward, with a separate choice to restore eligible files. Review file changes carefully because they can include your own edits.
- `/checkpoint` saves eligible files to a separate directory. Keep private files out of the project or exclude them. Automatic file rewind defaults to 512 MiB per chat and skips new snapshots when full. Set `MOON_REWIND_MB=0` before starting the engine to disable automatic capture.
- `/compact` uses provider-native compaction for Claude Code and Pi.
- **Settings → Appearance → Frosted glass** offers three choices on Windows. **System** follows Windows transparency effects and uses acrylic when available on Windows 10 version 1809 or newer, including Windows 11. **Always on** requests a separate window blur when acrylic is unavailable. If Windows declines, Moon renders a soft background behind its glass panels. This fallback draws its own colors without capturing the desktop. **Off** makes the window opaque. The choice applies only to Moon. Windows popups can remain solid.
- **Settings → MCP → Your servers → Moon computer use** is enabled by default in the Windows package. Search Settings for **computer use** to switch it off. Moon remembers if you disable or remove it. To restore it after removal, choose **Moon computer use** under **Add a server**. The server uses the bundled `moon computer-use` command on this PC. Your provider must support MCP tools and image results.
- The switch makes the tools available. Moon asks before sharing a screenshot of the active window with your provider. Check the window for private information first. Each click, scroll, short text entry or navigation key requires a fresh screenshot and separate approval. Choose **No** to deny once or **Cancel** to stop control until the server restarts.

See the [release notes](CHANGELOG.md) for the full feature list and the [verification checklist](QUALITY.md) for tested paths and limitations.
