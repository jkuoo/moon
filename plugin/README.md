# Local model: a Zeron plugin for llamactl

`local-model/` is a plugin for Zeron v0.3.32. It gives the person a settings page, a "Local model" page in the sidebar and a small card that floats over the window (a task manager for the model server and the PC) for a local llama.cpp server, and does all its work by running `llamactl`.

It was written against `apps/zgx/docs/plugins.md` and the built-in plugins in the reference checkout. The page has been seen working in Zeron; the card (version 1.1.0) and the setup form (1.2.0) have not been run there yet: see "What was checked" at the end. Its words never name Zeron or Moon (it runs in both), only "this app".

## What's in the folder

| File | What it is |
|---|---|
| `zeron-plugin.json` | The manifest: id `local-model`, permissions, the `llamactl` command, the tool, the seven settings. No `signature`: Zeron writes that. |
| `init.luau` | The entry: wires the modules, adds the page, the title-bar indicator, the card, the background check and the agent tool. |
| `llamactl.luau` | Runs `llamactl` (`zeron.run`), one call at a time per lane, and reads its exit status and JSON. |
| `model_server.luau` | What is known about the server (status, log, the action in progress) and the calls that change it. Also takes the server's status from a stats reading, so the page, the indicator and the card agree. |
| `sync.luau` | When the plugin loads, compares each setting with the config file (`llamactl config get`) and marks the ones that differ. When a setting is changed in Zeron, hands it to `llamactl config set`. Problems are reported beside the setting. |
| `page.luau` | The sidebar page, built from Zeron's own components (`@ds/…`). |
| `setup.luau` | First-run setup: asks `llamactl setup` whether the server program and model are chosen and what is on this PC, runs `llamactl pick` for Browse, and saves with `llamactl setup apply`. Tells `model_server.luau` when the server can't start yet. |
| `setup_view.luau` | The page's setup form (three rows, help, Save), the "Saved" note with Start, and the "Model files" section with Change…. |
| `card.luau` | The title-bar indicator and the floating card's frame: whether it is open or collapsed, where it sits, dragging, and the one constant (`ANCHOR`) that says where in Zeron's window it is hung. |
| `readout.luau` | What the card shows: the server line with Start, Stop and Restart, the bars and the lines, and the one-line form. |
| `stats.luau` | Runs `llamactl stats --json` every 2 seconds while the card is open and the window shows, and keeps the last good reading. |
| `reading.luau` | Reads a stats answer into plain values (anything missing or `null` is left out), and the rules for bar tones, stale readings and "working". No `ui` or `zeron` in it. |
| `format.luau` | How numbers are worded: 18.3k, 15.2 / 15.9 GB, 3 h 12 min. No `ui` or `zeron` in it. |
| `place.luau` | Keeping the card inside the window: the default corner, clamping, a drag. No `ui` or `zeron` in it. |
| `zeron.luau` | Zeron's SDK, copied unchanged from `apps/zgx/plugins-sdk/zeron.luau`. |

## Installing it for local development on Windows

Steps 1 and 2 are what `scripts\install.ps1` in the repository root does: run it from a normal PowerShell window, then restart Zeron (or start it, if it was closed). The script builds the two programs, installs them, copies this plugin into place and registers the agent with Zeron. Steps 3 to 5 are still done by hand in Zeron.

1. **`llamactl.exe` must be on the PATH when Zeron starts.** The script copies `llamactl.exe` and `harness-agent.exe` to `%USERPROFILE%\.cargo\bin`, which is on the PATH wherever Rust is installed. Zeron finds a plugin's program by its bare name on the PATH it had when it started (it also tries `.exe`, `.cmd` and `.bat`), and reads that PATH once, so restart Zeron after the script has run.
2. **The folder goes into Zeron's plugins folder.** A plugin is a folder at `<data>\plugins\<id>\`, and "dropping a folder in installs it" (`plugins-dev/README.md`). On Windows the data folder is `%LOCALAPPDATA%\Zeron` unless `ZERON_DATA_DIR` says otherwise (read from `crates/cli/src/paths.rs`; the docs only say `<data>`). So the script copies the folder to:

   ```
   %LOCALAPPDATA%\Zeron\plugins\local-model\
   ```

   with `zeron-plugin.json`, the plugin's `.luau` files and `zeron.luau` directly inside it. Run the script again after changing a file here: Zeron runs the copy, not this folder.
3. **Make it yours.** Copied in like this it is unsigned, so Zeron lists it as Unverified ("Unknown author"). Either of these signs it with this device's key:
   - With Zeron open, run `zeron plugin sign local-model` (the CLI talks to the running app; `zeron plugin sign <path>` signs a folder elsewhere). The installed CLI is `%LOCALAPPDATA%\Programs\Zeron\zeron.exe`.
   - Or open Settings → Plugins, open the plugin's consent sheet and choose "It's mine…".

   Once the plugin is yours, Zeron re-signs and reloads it each time one of its files is saved, and asks again only when the manifest asks for something new. (It shows "by @username" only when the key is registered to a Zeron account; signing as your own doesn't need that as far as the docs say.)
4. **Allow what it asks**, in Zeron's window (Settings → Plugins). Only the person can do this.
5. Check it: `zeron plugin list` shows its status, `zeron plugin verify <path>` its signature. An agent can ask Zeron's MCP tool `plugin_status { id = "local-model", snapshot = true }` for its status, what each placement matched and a picture of it.

The other documented route is `zeron plugin new local-model` (or New plugin in Settings → Plugins), which makes a signed, empty plugin of that id in the same place; these files then replace its own.

## What the person is asked to allow

| Permission | Why | How Zeron asks |
|---|---|---|
| `commands` (`llamactl`) | Every status check, action, log read, `config get` and `config set` is a run of `llamactl`. | Always asked, even for the person's own plugin. `llamactl` is not on Zeron's short list of harmless programs, so the sheet says a plugin that runs it can do anything the person can. |
| `pages.add` | The "Local model" page in the sidebar. | Asked once. (plugins.md says what stays inside the sandbox is allowed at once when the plugin is signed with this device's key and installed from Zeron's window; expect to be asked for a folder copied in by hand.) |
| `ui.add` | The indicator in the title bar (`#titlebar-actions`) and the floating card (`#titlebar-island`). | As above. |
| `tools` | The agent tool `local_model_status`. | As above. |

It does not ask for `network`, `navigate`, `service`, `notifications` or anything else.

## What it does

**Settings** (Settings → Local model, drawn by Zeron):

| Setting | Kind, default | Handed to llamactl as |
|---|---|---|
| Provider name | text, `local` | `provider.name` |
| Base URL | text, `http://127.0.0.1:8080/v1` | `provider.base_url` |
| API key | text, `none` | `provider.api_key` |
| Model | text, empty | `provider.model` |
| Context window | number, 65536 (4096 to 1048576, step 1024, tokens) | `provider.context_window` |
| Max output tokens | number, 16384 (256 to 131072, step 256, tokens) | `provider.max_output_tokens` |
| Start the server automatically | switch, on | `server.autostart` |

- **A setting is sent only when it is changed in Zeron**, with `llamactl config set <key> <value>`. Loading the plugin (starting Zeron, or saving one of the plugin's files) sends nothing, so a value set with `llamactl config set`, by hand in `config.toml` or by another tool stays as it is.
- **When the plugin loads, each setting is compared with the config file** (`llamactl config get <key>`, one call each, one after another). Where the two differ the setting shows "Differs" and "The config file has `<value>`. Change this setting to replace it." The config file's value is the one in use until the setting is changed in Zeron. The API key's value is never shown: the text only says the config file has a different key. "Differs" is worked out once per load; it goes when the setting is changed or the plugin loads again.
- Text is trimmed. Numbers are sent as whole numbers (Zeron's number field accepts decimals and does not enforce `step`, so the plugin rounds). The switch is sent as `true` or `false`. The config file's value is put in the same form before the two are compared.
- An empty text value is not sent: the setting shows "Empty" and llamactl keeps the value it had.
- A Base URL that does not start with `http://` or `https://` is not sent: the setting shows "Not saved" and why.
- A setting with nothing wrong shows no badge. While one is being sent it shows "Saving…"; the badge goes when llamactl has taken it. If llamactl refuses it the setting shows "Not saved" with llamactl's `message` (or, when there is none, its exit status and stderr/stdout) in the description's place. "Not checked" means the comparison at load could not be made. Zeron cuts that text at 200 characters.
- "Max output tokens" above "Context window" is still sent, and shows "Too high" until one of the two is changed.
- "Context window" is given to the server when it starts, so a change takes effect at the next restart. The setting's description says so.
- The API key is an ordinary text setting: Zeron shows it as typed and keeps it unencrypted on this PC, and so does the config file. The setting's description says so.
- If `llamactl` could not be run at all, the comparisons or sends that failed are made again (up to three times) once a status check shows it can be.

**Setup (new in 1.2.0).** `llamactl setup --json --no-scan` runs when the plugin loads, every 60 seconds while the window shows, and when the page opens. While it says `needed` (the server is on this PC and its program, its model or the image file it is set to load is missing):

- Setup remains available in the Local model sidebar page. Moon skips the startup reminder.
- The page shows the setup form instead of the server's status, readings and log: a short explanation, the llama.cpp download address as text (opening links needs `links.open`, which the plugin doesn't ask for), and three rows (Server program, Model, Image file (optional)), each with what `llamactl setup --json` found on this PC in a list, a Browse button (`llamactl pick <kind> --json`, the Windows open-file dialog, up to 290 seconds, in a lane of its own) and plain help. Found files are filled in: the configured file if it exists, else the first found. The image file follows the model: when the model changes, an image file filled in by the plugin is replaced by one from the new model's folder (or none); the configured one counts only while the configured model is chosen; one the person chose for this model stays. Browse refuses to open a second dialog, and the dialog closes if the app goes away. Save runs `llamactl setup apply`; what it refuses is shown under the rows. After saving, a note says what was saved with a Start now button.
- Start and Restart are disabled. The title bar indicator and floating card stay hidden until the local setup check finds the server program, model file and any selected image projector. A configured server can be stopped and still show its controls.
- Someone already set up sees a "Model files" section with the files in use and Change…, which opens the same form (with Cancel).
- After a save every setting is compared with the config file again. A setting still at its manifest default whose file value differs shows "In use" (neutral) with the file's value, since setup wrote it; one changed here shows "Differs" as before. The plugin can't write a setting's value, so this is how the settings page shows what setup chose. Defaults are never sent.

**The "Local model" page:**

- A status line: Stopped, Loading model…, Running (or Checking… / Unknown), with the model, the base URL and the pid, and under them the `message` from `llamactl status`.
- Start, Stop and Restart. Start is enabled only when the server is stopped; Stop and Restart only when it is loading or running. (If the status can't be read at all, the three stay enabled so the person isn't locked out.) While one runs, all three are disabled and the one pressed reads "Starting…", "Stopping…" or "Restarting…". Afterwards llamactl's `message` is shown: as a success note when `ok` is true, as an error otherwise.
- If the server goes from loading to stopped and nobody pressed Stop or Restart, the note is replaced by an error, "The server stopped while the model was loading", and the log is read again.
- If the server has been up for over two minutes and still isn't ready, a warning says the model hasn't answered at the base URL and suggests checking the log and the Base URL's port. (The two minutes are llamactl's `uptime_secs`; when llamactl doesn't know it, because it didn't start the server, they are counted from when the plugin first saw it loading.)
- Readings: GPU memory used / total with a progress bar, server RAM, uptime, context window. A reading llamactl leaves as `null` shows as "—".
- The server log: `llamactl log --tail 200`, in a monospace well that scrolls both ways, opened at its newest lines, with Refresh. It is read when the page opens, on Refresh, after each action, every 5 seconds while the server is loading, and once more when loading ends. While it is empty it says what to do, by the server's state.
- `llamactl status --json` is asked when the page opens and every 5 seconds while the page is open and Zeron's window is showing. The timer belongs to the page and stops with it. An answer that was asked for before Start, Stop or Restart finished is thrown away and asked for again, since it may describe the server as it was.
- When llamactl fails and its JSON has a `message`, the page shows that message and nothing else. Only when there is none (a timeout, output that isn't JSON, `llamactl` missing from the PATH) does it show the exit status and whatever llamactl or Zeron printed. A run that hangs past its time limit is titled as that command failing, not as llamactl being missing.

**In the title bar:** a dot and "Model": grey when stopped or unknown, blue and pulsing while loading, green when running. It is a button: a click opens the card, another closes it. Its tooltip (and its name for screen readers) says the state and what a click does, such as "Local model: Running · my-model. Click to show the card.", or "Local model: llamactl couldn't be run. …" when the status can't be read. Around the button is a status region whose name is the state alone, marked to be announced politely, so a screen reader can say a change of state without the click hint. If the card is on but Zeron's layout has no place to hang it (see `ANCHOR` under "Limits"), both say "The card can't be shown in this Zeron layout", and nothing is read for it.

**The card** (new in 1.1.0), about 300 wide, over whatever screen is showing:

- **Opening and closing.** Click "Model" in the title bar, or the card's own × button. The arrow beside the × folds the card to its header and one line (CPU %, RAM %, GPU memory %, tok/s) and back.
- **Moving.** Drag it by its header (the dot, "Local model" and the state). It stays whole inside the window, under the title bar, while it is dragged and when the window is resized. A drag also ends, where it had got to, when Zeron's window stops being the active one. Double-click the header to put it back in its corner (top right, under the title bar). With the header focused, the arrow keys move it 16 at a time, 64 with Shift.
- **Remembered.** Open or closed, folded or not, and where it sits are kept with `zeron.store` (one key, `card`) and come back when Zeron restarts. A card never moved follows the window's top right corner.
- **Header.** The same dot as the title bar's, "Local model", and the state in words: Ready, Loading…, Stopped, Not answering, Another server (a llama-server llamactl didn't start), Remote, or Starting… / Stopping… / Restarting… while an action runs.
- **Server line.** The model's name and "up 3 h 12 min", with small Start, Stop and Restart buttons. They call the same actions as the page's and are enabled by the same rule (`server.may` in `model_server.luau`). If an action fails, what llamactl said shows under the line until it is dismissed or another action is pressed.
- **System.** CPU: a bar, the percent and the number of cores. RAM: a bar and "19.6 / 63.9 GB".
- **GPU.** Memory: a bar and "15.2 / 15.9 GB"; under it the load, temperature and watts, each left out when llamactl doesn't know it. Without an NVIDIA tool the section is one line saying so.
- **Model server.** Its RAM and its share of the CPU, and "Slots 1 / 4 busy" when llamactl knows the slots.
- **Chat** (the chat used last). Its title on one line, a bar for the context ("18.3k / 65.5k (28%)"), "Last reply 18.2k in → 132 out · 56 tok/s", and a pulsing dot with the word "working" while the chat says it is working and was updated in the last 3 minutes (and not more than a minute in the future). "No chats yet" when there is none.
- **Totals.** Today and All time: "51.2k in · 4.3k out · 37 requests".
- **Top programs.** Up to five rows as llamactl orders them: the name (with "×32" when it is several processes), CPU % and memory.
- **Bars** are in the accent colour, the warning tone above 85% and the danger tone above 95% (Zeron's tone tokens). Each bar has its number beside it.
- **Numbers.** Thousands and millions with one decimal (18.3k, 1.2M), memory in GB with one decimal (MB under 1 GB; 1 GB is 1024 MB, as on the page), a `null` as "—".
- **Refreshing.** `llamactl stats --json` runs when the card opens and every 2 seconds after, only while the card is open, is really in the window (its anchor was found) and Zeron's window is showing. A tick is skipped while the last run hasn't answered. While `llamactl` is missing or too old it is tried every 10 seconds instead. Closing the card or hiding the window stops the timer; with the card closed nothing runs that didn't run before. Each good reading also updates the server's status, so the indicator and the page follow it, and while readings are that fresh (under 5 seconds old) the page's 5-second and the background 60-second `status` checks are skipped. While `stats` can't be read, the card asks `status` itself instead (every 2 seconds, every 10 when `llamactl` is missing), so the state in its header doesn't go stale.
- **When it can't read.** `llamactl` missing from the PATH: "llamactl couldn't be run" and why, as on the page. An older `llamactl` with no `stats` command: "llamactl needs updating", and to install the app again (or run `scripts\install.ps1` when building it). Any other failed or garbled answer: the last good reading stays, with a small "Last reading failed" (its tooltip says why); with no reading yet, what llamactl said. A reading older than 10 seconds is dimmed.

**For agents:** `local_model_status` (no input) returns the JSON of `llamactl status --json`, or fails with the same error text the page shows. It answers only while Zeron's window is open on this device.

## What llamactl must do for this to work

These come from reading how Zeron runs a plugin's program (`crates/plugin-guard/src/commands.rs`), not from the docs:

- **`start` and `restart` must not leave llama-server holding llamactl's stdout or stderr.** Zeron reads both pipes to their end before it answers the plugin. A server that inherited those handles keeps them open, so the run never finishes even though llamactl has exited. On Windows, Rust's `Command` passes on every inheritable handle, and llamactl's own stdout and stderr are inheritable. Clear `HANDLE_FLAG_INHERIT` on llamactl's standard handles before spawning the server (or spawn it with an explicit handle list), and give the server a file or `NUL` for its own output. If this goes wrong the page says "llamactl start didn't answer within 45 seconds" and carries on.
- Zeron starts llamactl with no console window (`CREATE_NO_WINDOW`). Start llama-server the same way, or a console window appears.
- Time limits the plugin sets: `status` 15 s, `stats` 10 s, `start`/`stop`/`restart` 45 s, `log` 20 s, `config get` and `config set` 20 s, `setup --no-scan` 15 s, `setup` 30 s (it searches for at most 4 s), `setup apply` 30 s, `pick` 290 s.
- `setup --json` prints `{"ok":true,"needed":…,"local":…,"message":…,"files":{"server"|"model"|"mmproj":{"path","found"}},"found":{"servers":[{"path"}],"models":[{"path","name","size_mb","parts","parts_found","complete"}],"mmproj":[{"path","name","size_mb"}],"complete","searched_ms"}}`; with `--no-scan`, `found` is `null`. `pick` prints `{"ok":true,"cancelled":false,"path":…}` or `{"ok":true,"cancelled":true,"message":…}`. `setup apply` prints `ok`, `message`, the files saved and the settings chosen, or exits 1 with `{"ok":false,"message":…}` and writes nothing. Past the limit Zeron stops llamactl and the plugin reports it.
- `stats --json` must print one line of JSON with `"ok": true` and a `system` object; the card reads `system`, `gpu`, `server`, `processes` and `usage` from it and treats anything missing or `null` as unknown. Its `server` object must hold what `status --json` prints (`running`, `healthy`, `loading`, …), because the plugin takes the server's status from it too. On failure: exit 1 and `{"ok":false,"message":"…"}`. A message containing "unknown command" is read as an older llamactl.
- `stats` runs every 2 seconds while the card is open, in the same queue as `status` and `log` (one at a time), so it should answer well within that.
- `config get <key>` must print `{"ok":true,"value":"<text>"}`, with numbers and switches as text (`"65536"`, `"true"`). Anything else shows as "Not checked".
- `status`, `stats` and `log` can run while a `config get`, a `config set` or an action is running. Actions, `config get` and `config set` never overlap each other. So a config write should replace the file in one step.
- Output is read as UTF-8, up to 16 MB. If something is printed before the JSON, the plugin also tries the last line on its own.
- The API key reaches llamactl as a command-line argument, as the contract says.

## What isn't there, and why

- **No health dot from `http://127.0.0.1:8080/health`.** The docs do allow it: `"permissions": ["network"]` with `"network": { "hosts": ["127.0.0.1:8080"] }` (`127.0.0.1` and `localhost` are different hosts, and a port names only that port). It was left out because `llamactl status` already reports `healthy`, the host list is fixed in the manifest while the base URL is a setting the person can change, it adds a consent prompt for a private address, and plugins.md names `ui.fetch` without giving its arguments or its answer's shape.
- **The title-bar indicator doesn't open the page.** `zeron.open` goes to home, a chat or a settings page, not to a plugin's page. It opens the card instead.
- **The card is part of Zeron's window, not a window of its own.** It can't leave the window, and it is drawn under Zeron's toasts, dialogs and the command palette. A native view inside the window (the browser panel's web page, a terminal) may be drawn over it. In a window too short for it, the readings scroll under the header, which stays in view with its collapse and close buttons; in a window narrower than the card, the card's right edge, where those buttons are, stays inside and its left side is cut off. It is hung by an element that Zeron doesn't list as stable (`ANCHOR` in `card.luau`, with the ones to try next written beside it), so a Zeron update or another template may need that one line changed.
- **The indicator checks in the background.** So that it isn't stale, `llamactl status --json` also runs once when the plugin loads and every 60 seconds while Zeron's window is showing, page open or not (`zeron.every`, whose floor is 30 seconds). To have no status check outside the page, remove these from `init.luau`: the two `zeron.place { … }` blocks (the indicator and the card), the `stats.watch(…)` line, the `zeron.every(…)` call (it calls `server.poll()`), and the `server.refresh()` line after it (that line is the check at load). Then remove `ui.add` from the manifest. Two things still run without the page: the seven `config get` calls at load, and a status check when an agent calls `local_model_status`. Without the check at load, a comparison that failed because `llamactl` couldn't be run is not made again until the page is opened.
- **`zeron.on_setting` isn't used.** It reports changes only, never the values a plugin starts with. Reading each `zeron.setting(id):get()` in one `ui.effect` covers both: the first value seen is compared with the config file, every later one is sent.
- **"Differs" has no button.** A plugin can't draw on its settings page or set a setting's value, so the only way to make Zeron's value win is to change the setting, and the only way to make the file's value show in Zeron is to type it in.
- **English only.** The words are plain strings in the code, not a `locales/` folder.
- **No icon.** Zeron shows the plugin's initial on a coloured tile.
- **Nothing keeps a process alive.** Every `llamactl` call is one run that ends.

## What was checked

- `zeron-plugin.json` parses, has no byte-order mark, and passes the manifest rules in `crates/engine/src/plugins/manifest.rs` and `apps/zgx/src/plugins/settings.rs`, checked by hand and by a script that restates them.
- `zeron.luau` is byte-for-byte the SDK file (same SHA-256).
- Every `zeron.*` call is in plugins.md and in the SDK. Every `ui.*` call and `@ds/…` component is used the same way by a built-in plugin or by the design system's own source.
- A structural check of the plugin's Luau files (strings, interpolated strings, brackets, `function`/`if`/`do` … `end`, if-expressions), validated first against all 775 Luau files in the Zeron checkout, and shown to catch a deleted bracket or keyword in these.
- For the card: each `ui.*` call, prop and `@ds/…` component it uses was found in use in Zeron's own source at v0.3.32 (the title bar, the sidebar's and the panel's resize handles, the lightbox, the session hover card, the Git plugin's timer). The window's size is read from `ui.window.size`: plugins.md still says `ui.shared("zeron.window")`, which that version no longer has. The pure logic (`format.luau`, `place.luau`, `reading.luau`) was ported by hand to JavaScript and run against the example in llamactl's contract and the edge cases; the Luau itself was not run.
- The shapes of `llamactl status --json`, `config get` and `config set` (success and failure) were read from the real program's output.

Not checked for 1.2.0: the setup form, the toast, the "Not set up" states and the "In use" badge have not been seen in a window; the Luau was checked by reading it against the SDK and `ui/ds/select.luau`, `banner.luau` and `settings.luau`, and with a structural checker. The file dialog has not been opened from the app.

Not checked: no Luau compiler, analyzer or Zeron test harness was available without a build, so nothing here was compiled before it was installed. The page has since been seen working in Zeron. The card has not: whether it floats where `ANCHOR` puts it, how it looks, and the drag have never been seen, and zgx's own source (the framework under Zeron) wasn't available, so what a pressed element receives was read from how Zeron's code and tests use it.
