# RustHarness plan

Written 2026-12-14. Replaces the earlier "build the whole app ourselves" plan.

## Goal

A lightweight desktop agent app for our own use that talks directly to our local model, with no third-party agent in the middle. It should feel close to DeepSeek Harness: chat, file and command tools, approvals, plugins, server control without a terminal, and later browser control, computer control, teams and scheduling.

## Approach

Use Zeron as the interface and write the rest ourselves.

| Piece | What it is | Who makes it |
|---|---|---|
| Zeron 0.3.32 | The window: chats, panels, themes, plugin system | Already exists (MIT), installed |
| `harness-agent` | Our own agent. Talks straight to `llama-server`, runs tools, asks for approval | We write it, in Rust |
| `llamactl` | Small helper that starts, stops and reports on `llama-server` | We write it, in Rust |
| Zeron plugin | Settings (provider, base URL, model, context size) and a "Local model" page with start/stop buttons | We write it, in Luau |
| `llama-server` + Qwen4 | The model | Already working |

We only change Zeron's own code if a plugin cannot do something we need.

## What is already done (2026-12-14)

- Installed: Rust 1.100.1, Visual Studio Build Tools 2026 (C++ and Windows SDK), Git 2.56.1, CMake 4.4.4. A test Rust program compiled and ran.
- Installed: Zeron 0.3.32 at `%LOCALAPPDATA%\Programs\Zeron`. Its window opens and runs on this PC.
- Zeron's source at the same version is in `reference/zeron` for reading only.
- Tested the model's tool use through `llama-server`: 5 of 5 passed (one tool call, a read-edit-answer loop, a plain answer with no tool, two calls at once). This was a small test, not a long task.

## What is built (2026-12-14)

Stages 1 to 4 are written and tested. Stages 5 to 7 are still to do.

Seen inside Zeron on 2026-12-14: the window opens on this PC, the "Local model" page shows the running server with its readings and log, and the agent answered a message in a real Zeron chat. Later that day a chat there also read project files and described an attached screenshot. Not yet seen in the window: editing files, running commands, and the approval questions (that chat was in Full access, which does not ask).

Known trap: a new chat in **Worktree** checkout needs the project to have at least one git commit. Without one, Zeron rejects the message ("git: fatal: invalid reference: HEAD") but its window keeps showing "Sending…" forever. Use **Local checkout**, or make a first commit. The rejection reason is only visible in Zeron's chat database, not in its window or log.

- `crates/agent` builds `harness-agent.exe`: chat with streaming and reasoning levels, the model picker, cancel, the context ring, eight tools (read, list, search, find, edit, write, run command, to-do list), approvals, summarising long conversations, saving and resuming chats, images, and starting the model server when a chat needs it.
- `crates/core` and `crates/llamactl` build `llamactl.exe`: start, stop, restart, status (GPU, RAM, uptime, real context size), server log, and config get/set.
- `plugin/local-model` is the Zeron plugin: a settings page and a "Local model" page. The page runs inside Zeron; its Start, Stop and Restart buttons and the settings page have not been exercised there yet.
- Task-manager card (added later on 2026-12-14): the agent keeps a token tally per chat in `%USERPROFILE%\.rustharness\usage`, `llamactl stats` reports CPU, RAM, GPU, busiest programs, server slots and the token totals in about 0.3 s, and the plugin (version 1.1.0) draws them in a floating, draggable card opened from the title bar's "Model" indicator. The tally and `stats` are tested and checked against the real model; the card was opened, dragged and closed in Zeron on 2026-12-14 (its saved position shows it), but its readings have not been compared on screen.
- `crates/e2e` holds 105 automated tests (83 when first written) that play Zeron's side of the conversation against the real agent program with a stand-in model. All pass.
- `scripts/install.ps1` builds everything and puts the two programs, the plugin and the agent registration where Zeron looks.

Checked against the real model: auto-start, a read-edit-run task with approvals, a multi-step task in Full access, a declined edit, summarise-then-recall, and start/stop of the server including two starts at the same moment.

Things learned that change the design:

- The model's template accepts reasoning levels off, low, high and xhigh, not medium. The levels offered are a setting (`provider.reasoning_levels`).
- Zeron's Supervised mode approves read and search requests by itself, so reads outside the project folder are asked under a different kind to make sure the user sees the question.
- Changing files outside the project folder asks even in Full access.
- The list of blocked destructive commands is tested on text only. It is a seatbelt, not a sandbox.
## How the pieces connect

Checked against Zeron's source; file references are under `reference/zeron`.

**Our agent and Zeron**

- Zeron has a built-in way to add our own agent: Settings → Providers → Add an agent → "Run your own agent". It takes a name, a command and environment variables (`apps/zgx/ui/screens/settings/add_agent.luau`).
- Windows quirk: the command box treats `\` as an escape. Write the path with forward slashes, for example `C:/Projects/RustHarness/target/release/harness-agent.exe`.
- Zeron talks to the agent over the Agent Client Protocol (ACP), version 1, as JSON lines on standard input and output (`crates/harness/src/acp/mod.rs`).
- Zeron gives the agent no file or terminal access of its own. Our agent must read files, edit files and run commands itself.
- The least our agent must do: answer `initialize`, create a session, stream reply text, finish each turn with a stop reason, and stop when cancelled.
- Extra interface features switch on when our agent reports them:

| Our agent sends | Zeron shows |
|---|---|
| Model list and reasoning level options | Model and effort pickers |
| Permission requests | Approval prompts |
| Tool calls with before/after text | Diff views |
| A plan | To-do list |
| Token usage | Context-usage ring |
| Image support flag | Image attachments |
| Session loading support | Resuming old chats |

- Zeron has two access modes for our agent: Supervised (reads allowed, everything else asks) and Full access. We decide what Full access permits.
- Zeron needs the model list within 10 seconds of starting the agent, so the agent must not wait for the model to load before answering.

**The plugin and Zeron**

- A plugin is a folder in `%LOCALAPPDATA%\Zeron\plugins\<id>\` with a manifest and a Luau script. Our own plugins reload on save (`apps/zgx/docs/plugins.md`).
- Settings: Zeron draws the settings page from a list we declare (text, number, choice, switch). That covers provider, base URL, model and context size.
- Pages: a plugin can add its own sidebar page. The start/stop buttons and status go there.
- Local network: the plugin may poll `127.0.0.1:8080` if the manifest names that exact address.
- Running programs: a plugin can run a named program for at most 5 minutes and only gets the output at the end. It cannot keep a server running itself. This is why `llamactl` exists: `llamactl start` launches `llama-server` detached and returns at once.
- No GPU or RAM readings are built in. `llamactl status` will report them using `nvidia-smi`.
- Plugins have their own storage (a small database) and can offer tools to agents.

**Settings flow**

One config file, for example `%USERPROFILE%\.rustharness\config.toml`, holds provider, base URL, API key, model, context size, max output and the server launch options. The plugin writes changes through `llamactl config set`. The agent and `llamactl` both read it.

## Stages

Each stage ends with something to open and try.

0. **Proof of connection.** Open Zeron and confirm it runs well on this PC. Register a tiny agent that just echoes text, to prove the "Run your own agent" route works on Windows. Start the Rust project and git.
1. **Chat.** The agent streams replies from `llama-server`, with reasoning levels, the model picker, cancel, and the context-usage ring.
2. **Tools and approvals.** Read, list, search, edit and write files; run commands; diff views; to-do list; Supervised and Full access.
3. **Long sessions.** Summarize old conversation to stay inside 64K; save and resume chats; image attachments.
4. **Server control.** `llamactl` and the plugin: settings page, start/stop/restart, live GPU and RAM, server log.
5. **Add-ons (MCP) and browser control.** The agent connects to MCP add-ons, including Zeron's plugin tools and the Playwright browser add-on.
6. **Helper agents, teams and scheduling.** Scheduling may work as a plugin, since plugins can run on a timer and send a chat a message.
7. **Computer control on Windows.** First try reusing DeepSeek Harness's standalone computer-control add-on; write our own only if that fails.

## Open risks

- **Zeron with the model loaded** worked once (2026-12-14): the window ran and a chat was answered while the model held 15.2 of 15.9 GB of GPU memory. Not yet tried over a long session.
- **Keeping the server alive.** Tested in a stand-in for Zeron's process group: the server survived its starter exiting. Not yet confirmed from inside Zeron itself.
- **GPU memory.** The model uses about 15.3 of 16 GB. Zeron draws with the GPU too, so its use needs measuring with the model loaded.
- **Memory target.** Zeron measured itself at about 205 to 235 MB on Linux. Our agent adds a little. Unmeasured on Windows.
- **Model quality on long tasks.** Tool use passed a small test only. Browser and computer control depend on the model reading screenshots well, which is untested.
- **Safety.** The model has its refusals removed. Approval prompts stay on by default, and Full access should still block clearly destructive commands.
- **Zeron changes fast.** It releases almost daily. We stay on 0.3.32 until we choose to update, and retest when we do.

## Decisions on record

- No OpenCode or other third-party agent; our own agent talks to the model.
- Rust for our code; Luau only for the Zeron plugin.
- Left out: cloud sync (Harness has none), SSH remotes, plugin market, chat-app connectors, voice input, Office tools.
- Fallback if Zeron proves unworkable: our own app with GPUI and GPUI Kit, reusing the same `harness-agent` unchanged.
- Do not ship anything under DeepSeek's or Zeron's name or logo.

## Our own build of Zeron (started 2026-12-16)

The user wants one installer to share privately with a friend: Zeron with our agent, helper and plugin built in, crediting Zeron (MIT, keep its LICENSE and notices). It needs its own name, icon, data folder and port, and Zeron's updates off.

Step 1, an unchanged build, is done on this PC:

- Source: `C:\Projects\zeron-src`, a separate git copy of tag v0.3.32. `reference/` stays read only.
- Engine, in the source folder: `ZERON_ENGINE_VERSION=0.3.32 LUAU_CXXFLAGS=-DNDEBUG cargo build --release --locked -p zeron -j 8` (7 minutes).
- Window, in `apps/zgx`: `ZERON_BETA_VERSION=0.3.32 LUAU_CXXFLAGS=-DNDEBUG cargo build --release --locked --features beta --target-dir target -j 8` (5 minutes).
- Put together: `node moon/stage.js C:/Projects/zeron-src C:/Projects/zeron-build/zeron-0.3.32 0.3.32`. Then `zeron.exe --verify-package` must exit 0.
- Seen: it opens, its engine answers, no errors in its logs, and its interface and plugin files are identical to the official install. No chat was run in it.
- Testing beside the installed Zeron: set `ZERON_DATA_DIR`, `ZERON_IPC_PORT` (the installed one uses 27654) and `ZERON_AUTO_UPDATE=0`. Without them it opens the user's real data. Closing the window leaves its engine running.

Step 2, Moon (the user's name for it, 2026-12-16): our changes on top of that source live in `moon/`; `moon/README.md` says what differs from Zeron and how to build and test it. First-run setup (finding llama.cpp and a model, choosing files, saving the config) is in `llamactl setup` / `llamactl pick` and the plugin's `setup.luau` and `setup_view.luau`.

Moon 1.0.0 is in `C:\Projects\zeron-build\moon-1.0.0`. Seen working in its window on 2026-12-16, with separate data: first start and setup, file dialog, card, About page, a chat with a stand-in model server, and approvals (allow and deny). Not tried: a full chat with the real model in Moon, pictures, another PC.

The installer, `C:\Projects\zeron-build\installer\Moon-1.0.0-setup.exe`, was made on 2026-12-16 with Inno Setup 6.7.3 (`moon/installer.sh`). Installing, installing over a running Moon and uninstalling were tested on this PC; the installed Zeron was not touched. Not tried: a PC without our build tools.

## Reference

- PC and model setup: `C:\llama\start-qwen4.ps1`, model at `C:\models\qwen4`, API at `http://127.0.0.1:8080/v1`, model name `qwen4`.
- Zeron source: https://github.com/zeronsh/zeron (MIT)
- ACP Rust SDK: https://github.com/agentclientprotocol/rust-sdk (Apache-2.0). Zeron hand-writes its side, so we can use the SDK or plain JSON.
- DeepSeek Harness source: https://github.com/deepseek-ai/deepseek-harness (MIT)
