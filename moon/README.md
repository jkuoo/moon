# Moon

## Moon in the terminal

Open a terminal in your project and type `moon`. The Windows installer offers to add Moon’s `bin` folder to your user PATH. Reopen the terminal after installation. For a portable build, run `bin\moon.exe` directly or add its directory to PATH.

![Animated terminal, shown with sample chats](art/Moon-CLI-preview.gif)

The moon animates while the welcome screen is idle. The first message or command returns to normal terminal scrollback. Run `moon --preview 72` for a single sample frame without connecting to the engine. Set `MOON_NO_ANIMATION=1` for a still moon, `NO_COLOR=1` to disable colors or `MOON_PLAIN=1` for simple line input.

| Command | What it does |
| --- | --- |
| `moon` | Show recent conversations and start composing in the current folder. A new chat is created on the first send. |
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

## Chat controls in the preview

- **Settings → Account switching** has an opt-in switch for each supported provider. When Moon sees an exhausted allowance or a blocked turn it asks the provider to activate another saved login once idle. The login changes for the provider on this device. Moon skips known exhausted, signed-out and unswitchable accounts. Keep requests on the same provider. Check the active account and retry a stopped turn manually to avoid running tools twice.
- **Activity** keeps working chats in the list by default. Settings → Activity can still move them into a separate Working group.
- **Settings → General → Add to queue / Send now** controls the main and side chat shortcuts during a reply. A fresh profile queues with Enter and sends now with Ctrl+Enter. The choices also include Alt+Enter and Ctrl+Shift+Enter. The two actions always have different shortcuts. Send now uses the same engine path as promoting a queued message. It can interrupt a turn if the agent cannot steer or if the configuration changes. Shift+Enter inserts a newline. The existing Send with setting still controls idle chats.
- **Fork chat** in the sidebar menu creates an independent chat through the latest completed reply. The two chats share the checkout.
- **Rewind chat** next to Copy on a user message removes that prompt and the later conversation from the current chat. The separate file checkbox starts off. Review the listed paths before enabling it. Moon refuses stale confirmations and conflicting worktree changes. Rewind does not erase provider records, database history, log files or other external effects.
- **Output speed** beneath a reply uses reported output tokens divided by elapsed turn time, including tool waits. A missing measurement leaves the readout blank.
- **Open chats folder** opens `%LOCALAPPDATA%\Moon\Chats`. Completed turns, forks and rewinds update one plain Markdown file per chat. The names use a hash of the chat ID. Treat these as private, generated text copies. The app still loads its local database from `profiles\local\docs.sqlite3` under the Moon data directory. Previous chats appear in the folder when updated. The Markdown exports are for reading. Editing one won't change the chat.
- **Switching models** keeps the same Moon chat. Pick the next provider in the composer and send your next message there. Fresh Codex and Claude sessions use recent context from Moon. Moon starts temporary Codex threads and disables Claude's native transcript persistence. This leaves previously saved provider chats alone. A switch sends recent messages and selected tool context to the chosen provider, subject to size limits. Live tools, provider settings and the complete state of a long conversation do not transfer. Other providers can retain their own records.
- **Devin** retries transient status checks and allows up to five seconds for a successful browser login to finish writing its private file.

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

Moon is our own build of [Zeron](https://github.com/zeronsh/zeron) (MIT) with our agent, helper and plugin inside. It is for private use and is not made or checked by Zeron's developers. Zeron's LICENSE and notices ship in the app, and Settings > About credits it.

## What is different from Zeron

- Its own name, icon, data folder (`%LOCALAPPDATA%\Moon`), window state (`%APPDATA%\moon`) and port (27754), so it runs beside Zeron.
- The "Local model" agent, `llamactl` and the `local-model` plugin are built in. Nothing to register or approve.
- New chats start in Supervised in the project's own folder. The local agent has no preset model name or model file.
- No account, cloud, crash reports or self-update. Every address of Zeron's own servers is replaced by `edge.invalid`, which cannot exist.
- Its own links (`moon://`, registered by the installer) and uninstall ID (`E69AD026-3115-4650-BB24-288E3C131839`, the installer's AppId).
- Fixes to Zeron 0.3.32 itself: the approval box kept the first request's text when a second one followed at once (`ui/ds/composer.luau`), and this computer could be taken for a remote one at startup, so its model list never refreshed (`src/chat.rs`). Drop them when a newer Zeron has its own.
- The first start opens the centered Moon start page. Existing profiles can reopen the last chat. Local model setup stays in the sidebar. The title bar indicator and floating card only appear after a successful local file check, including any selected image projector.
- `zeron.exe` and the internal names stay, so that a new Zeron release can be taken over with few conflicts.

## Building it

1. Get a copy of Zeron's source at the wanted tag, outside this folder, and put an empty file named `.moon-source` in it.
2. `cargo build --release` in this workspace.
3. `node moon/prepare.js <source>` applies `moon.patch`, copies `moon_rewind.rs`, `moon_transfer.rs`, `moon_history.rs`, `moon_usage.rs`, `usage.luau`, `import.luau` and the two Moon plugins into place, then runs `rename.js`.
4. `moon/build.sh <source> <output folder>` from Git Bash. The output folder must not exist yet.
5. `<output folder>\zeron.exe --verify-package` must exit 0.

Repeat steps 3 and 4 after plugin changes. The engine verifies the built-in plugin checksums. Edit the standalone Rust and Luau files under `moon/` here. Their copies in the prepared tree are generated.

Run the Moon-specific tests from the fully prepared tree with `cargo test --locked -p zeron-engine -p zeron-doc -p zeron-harness --lib --test side_chats --test provider_switch moon_`. The integration tests load the bundled account switcher and compile the modified Luau views.

To change Zeron's code, use a second copy, so that unchanged files in `<source>` keep their time and aren't built again: `git -C <source> worktree add --detach <copy> HEAD`, put `.moon-source` in it, run `prepare.js <copy> --patch-only`, edit there, save with `git -C <copy> diff --binary > moon/moon.patch`, then run `prepare.js <source>`. A build takes about 5 minutes.

## Making the installer

`moon/installer.sh <source> <output folder of the build> <folder for the installer>` from Git Bash. It needs Inno Setup 6 (`winget install JRSoftware.InnoSetup`) and makes `Moon-1.0.0-setup.exe` from `moon.iss`. It installs for one user, without administrator rights, and is not signed, so Windows can warn about an unknown publisher. Installing and uninstalling end a running Moon. Uninstalling keeps chats (`%LOCALAPPDATA%\Moon`) and settings (`%USERPROFILE%\.rustharness`). Keep installers out of git. For a new version, change it in `moon.iss`, `zeron.rc` and the About page.

## Testing beside a real install

Set `ZERON_DATA_DIR`, `APPDATA` and `RUSTHARNESS_HOME` to scratch folders. Closing the window leaves its engine running for a while.

Sending a message starts the configured model server by itself. To test chats without loading a model, point `[provider] base_url` in the scratch `config.toml` at a stand-in server and `[server] exe` at a file that doesn't exist. Nothing runs the plugin's Luau outside the window, so open the page and the card after every change to them.

## Conversation tools

Open **Settings → General → Conversation tools** to change the prompt rail, local suggestions, spacing, sidebar shortcuts or focus mode.

- Hover over a tick to preview your prompt and a brief excerpt of its reply. Click to jump. Click the ribbon inside the preview or Shift+click the tick to toggle a bookmark. The ribbon below the rail cycles through saved prompts in this conversation. All ticks return to the same size when the pointer leaves. Saved prompts keep their accent color. Bookmarks are local to this desktop profile.
- Use **Ctrl+F** to find text inside the chat. Use **Chat marker** on a sidebar entry to label the whole chat.
- The idle composer shows a complete follow-up when one fits. Tab copies it into your draft. Escape dismisses it. Typing your own text hides it. Suggestions use local rules on the latest exchange and make no provider requests.
- Use **Undo** within eight seconds of archiving or confirming deletion. Deletion waits for that timer. Use **Settings → Notifications** for optional completion and input-request sounds.

## CLI and Windows controls

Run `moon .` from a project. Type `/model` or `/chats` to filter choices. Set `/status full`, `/status minimal` or `/status off`. Use `/desktop` for the current installed-profile conversation. `moon doctor` checks the connection. `moon update` explains how to launch a trusted local installer.

- `/fork` makes a separate chat. `/rewind` previews removal from the selected prompt onward, with a separate choice to restore eligible files. Review file changes carefully because they can include your own edits.
- `/checkpoint` saves eligible files to a separate directory. Keep private files out of the project or exclude them. Automatic file rewind defaults to 512 MiB per chat and skips new snapshots when full. Set `MOON_REWIND_MB=0` before starting the engine to disable automatic capture.
- `/compact` uses provider-native compaction for Claude Code and Pi.
- **Settings → MCP → Moon computer use** prepares an optional local server running `moon computer-use`. Use a provider that supports MCP tools and image results. Review the foreground window before sharing. Each image goes to the connected provider. Each input requires a new approval and a fresh image. Choose **No** to deny once or **Cancel** to stop control until the server restarts.

See [the verification checklist](QUALITY.md) for the tested paths and limitations.
