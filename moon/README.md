# Moon

Moon is our own build of [Zeron](https://github.com/zeronsh/zeron) (MIT) with our agent, helper and plugin inside. It is for private use and is not made or checked by Zeron's developers. Zeron's LICENSE and notices ship in the app, and Settings > About credits it.

## What is different from Zeron

- Its own name, icon, data folder (`%LOCALAPPDATA%\Moon`), window state (`%APPDATA%\moon`) and port (27754), so it runs beside Zeron.
- The "Local model" agent, `llamactl` and the `local-model` plugin are built in. Nothing to register or approve.
- New chats start in Supervised, with the local model, in the project's own folder.
- No account, cloud, crash reports or self-update. Every address of Zeron's own servers is replaced by `edge.invalid`, which cannot exist.
- Its own links (`moon://`, registered by the installer) and uninstall ID (`E69AD026-3115-4650-BB24-288E3C131839`, the installer's AppId).
- Fixes to Zeron 0.3.32 itself: the approval box kept the first request's text when a second one followed at once (`ui/ds/composer.luau`), and this computer could be taken for a remote one at startup, so its model list never refreshed (`src/chat.rs`). Drop them when a newer Zeron has its own.
- The first start opens the Local model page, and leaving that page reads the model list again.
- `zeron.exe` and the internal names stay, so that a new Zeron release can be taken over with few conflicts.

## Building it

1. Get a copy of Zeron's source at the wanted tag, outside this folder, and put an empty file named `.moon-source` in it.
2. `cargo build --release` in this workspace.
3. `node moon/prepare.js <source>` applies `moon.patch`, copies the plugin in and runs `rename.js`.
4. `moon/build.sh <source> <output folder>` from Git Bash. The output folder must not exist yet.
5. `<output folder>\zeron.exe --verify-package` must exit 0.

After any change to the plugin, do steps 3 and 4 again: the engine has the plugin's checksum compiled in and refuses other files.

To change Zeron's code, use a second copy, so that unchanged files in `<source>` keep their time and aren't built again: `git -C <source> worktree add --detach <copy> HEAD`, put `.moon-source` in it, run `prepare.js <copy> --patch-only`, edit there, save with `git -C <copy> diff --binary > moon/moon.patch`, then run `prepare.js <source>`. A build takes about 5 minutes.

## Making the installer

`moon/installer.sh <source> <output folder of the build> <folder for the installer>` from Git Bash. It needs Inno Setup 6 (`winget install JRSoftware.InnoSetup`) and makes `Moon-1.0.0-setup.exe` from `moon.iss`. It installs for one user, without administrator rights, and is not signed, so Windows can warn about an unknown publisher. Installing and uninstalling end a running Moon. Uninstalling keeps chats (`%LOCALAPPDATA%\Moon`) and settings (`%USERPROFILE%\.rustharness`). Keep installers out of git. For a new version, change it in `moon.iss`, `zeron.rc` and the About page.

## Testing beside a real install

Set `ZERON_DATA_DIR`, `APPDATA` and `RUSTHARNESS_HOME` to scratch folders. Closing the window leaves its engine running for a while.

Sending a message starts the configured model server by itself. To test chats without loading a model, point `[provider] base_url` in the scratch `config.toml` at a stand-in server and `[server] exe` at a file that doesn't exist. Nothing runs the plugin's Luau outside the window, so open the page and the card after every change to them.
