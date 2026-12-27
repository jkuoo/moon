# Moon releases

## 1.2.0

**Windows x64** · Download `Moon-1.2.0-setup.exe` below. Finish active work and close Moon and its CLI before a manual upgrade. The unsigned installer reuses your existing Moon profile. With automatic updates enabled, Moon 1.1.0 downloads the update and installs it after an idle exit.

### Conversations and models

- Switch models during a reply to continue in the same chat without sending another message. Moon shares recent messages, partial progress and selected tool context with the chosen provider. Your draft and queue stay separate. Check interrupted commands before repeating them.
- Hover over your prompt and choose **Edit message** to revise it or pick another model. **Save and resend** replaces that turn and everything after it. Rewinding also removes the associated model switch. Restoring eligible file changes remains optional.
- Moon keeps Devin sessions separate from the standalone Devin history and hides older handoff instructions in imported conversations. The SWE-2.1 Ultrafast picker checks that Devin accepts both the model and speed.
- Replace a saved Claude Code, Pi or OpenCode API key from **Settings → Providers** without removing the account or losing its settings.

### Dictation and interface

- Click the microphone to start and the square to finish. Live captions appear as particles flow from the waveform to the words. The timer sits in the upper right. Escape cancels and keeps your draft. The keyboard shortcut still supports push-to-talk.
- Local recognition previews recent speech and may revise it. When you stop, Moon transcribes the full recording into an editable draft.
- Dropdown highlights have even margins, and Windows uses fractional letter positions for more consistent spacing.
- Dismiss compact notifications by clicking, swiping or using the close button. Completed and idle checklists disappear automatically. Follow-up suggestions focus on concrete unfinished work.

### Chat recovery and startup

- Restore deleted chats from **Settings → Trash**. The default retention period is 30 days. Choose 7, 14, 30, 60 or 90 days for future deletions. Expired chats are permanently deleted when Moon checks Trash. Regular archives do not expire.
- Enable **Settings → General → Start Moon at sign-in** to reopen the app after signing in to Windows.
- The engine can resume eligible interrupted replies from the past 12 hours, with up to three consecutive recovery attempts. Stopped replies and chats waiting for input stay paused. Running terminal processes cannot be restored.

## 1.1.0

**Windows x64** · Upgrade an existing Moon installation by running `Moon-1.1.0-setup.exe` once. Finish active work and close Moon first. The installer is unsigned and keeps the existing chat database and settings.

### GitHub updates

- Installed copies check the latest stable release of `jkuoo/moon` after startup and about every six hours. Moon checks the installer name, version, size and GitHub SHA-256 digest before use.
- Updates install when Moon exits with chats idle and the CLI closed. The installer waits for the desktop, engine and bundled helpers to exit. Busy sessions defer the update. No forced reboot.
- Use **Settings → About** to turn off automatic updates, check manually, download a release or open release notes. Portable copies can check for updates. Run `moon update` to check from a terminal.

### Conversations and providers

- Continue one Moon chat across models and providers. Moon passes recent text to the new provider. New Codex threads are temporary and new Claude sessions disable native transcript persistence.
- Browse local Claude Code, Codex and Devin histories in **Settings → Import**. Search, filter and copy one chat into Moon. Keep the original history intact. Reuse the original workspace where possible or open a separate workspace automatically.
- Import a transcript file, export Markdown or JSON, and open the Moon chats folder. The local Moon database remains the source of chat history.
- Fork a conversation or rewind it in place from a selected prompt. Rewind previews affected files and asks separately whether to restore eligible project files. External actions and provider history cannot be undone.
- Enable account switching per provider. After a quota block, Moon can select the next eligible saved account when idle. Retry an interrupted turn yourself to avoid repeated tool actions.
- Devin sign-in handles temporary status errors and gives the browser time to finish. Active chats stay in Activity by default.

### Chat controls and usage

- Navigate with an animated prompt rail. Preview a prompt and a short answer, jump to a turn, bookmark it or cycle through saved prompts. Search a conversation with **Ctrl+F** and label chats with colored markers.
- Accept a locally suggested follow-up with **Tab** or dismiss it with **Esc**. The compact composer only shows suggestions that fit. Attachment and send icons have been realigned.
- Choose separate keyboard shortcuts for queueing and sending during a response. The defaults are **Enter** to queue and **Ctrl+Enter** to send now.
- Undo archive or delete within eight seconds. Enable optional sounds for completed replies and approval requests. Adjust spacing, sidebar shortcuts and focus mode.
- Keep the context indicator visible during replies. Choose a supported Claude context size and an earlier auto-compaction threshold.
- See output tokens per second and time to first text when reported. **Settings → Usage** groups token totals by model, provider, project or account, with date filters, cost estimates, optional warnings and reported quota resets.

### Desktop and terminal

- Type `moon` in a project to use the same local engine, chats, provider accounts and saved chat preferences. Resume, import, export, fork, rewind, checkpoint or compact supported chats, switch models and open a conversation on the desktop.
- The CLI adds an animated moon with finer detail, reduced flicker, a still option, fuzzy search, status layouts and `moon doctor`. The installer can add the CLI to the user PATH.
- New profiles open a centered start page. An unconfigured local model stays out of the title bar and startup notifications. The old default model name is gone.
- **Settings → Appearance → Frosted glass** offers System, Always on and Off. Always on requests native window blur and uses a soft background when Windows cannot provide it. The Settings button keeps its full width.
- **Moon computer use** is available by default for compatible Windows MCP providers. Each screenshot and input action requires approval. Disable it in **Settings → MCP**.
- Bounded chat caches, earlier stream cleanup and compressed rewind snapshots reduce retained data. Restoring a maximized side panel preserves the chat layout, and long drafts keep their highlighting cache when the composer animation settles.
