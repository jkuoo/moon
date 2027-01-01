// Turns a clean copy of Zeron's source into Moon's: the patch, our plugin, then the name.
//
//   node moon/prepare.js <zeron source folder> [--patch-only]
//
// Every change in that folder is thrown away first, so it must be a copy kept for this
// (it needs a file named .moon-source in it). To change the patch: run with --patch-only,
// edit the source, then
//   git -C <folder> diff --binary > moon/moon.patch
// and run it again without --patch-only.
'use strict';
const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');

const [src, only] = process.argv.slice(2);
if (!src || !fs.existsSync(path.join(src, '.moon-source'))) {
  console.error('usage: node prepare.js <zeron source folder with a .moon-source file in it> [--patch-only]');
  process.exit(2);
}
const git = ['git', 'C:\\Program Files\\Git\\cmd\\git.exe'].find((exe) => { try { execFileSync(exe, ['--version']); return true; } catch { return false; } });
const run = (...args) => execFileSync(git, ['-C', src, ...args], { stdio: ['ignore', 'inherit', 'inherit'] });

const plugin = path.join(src, 'apps/zgx/plugins-builtin/local-model');
const switching = path.join(src, 'apps/zgx/plugins-builtin/account-switch');
// Files that come out the same keep their old time, so that cargo doesn't build them again.
const before = execFileSync(git, ['-C', src, 'status', '--porcelain', '-z', '-uall'], { encoding: 'utf8', maxBuffer: 1 << 26 })
  .split('\0').filter(Boolean).map((line) => path.join(src, line.slice(3))).filter((file) => fs.existsSync(file))
  .map((file) => ({ file, bytes: fs.readFileSync(file), time: fs.statSync(file).mtime }));
run('checkout', '-q', '-f', 'HEAD', '--', '.');
fs.rmSync(plugin, { recursive: true, force: true });
fs.rmSync(switching, { recursive: true, force: true });
run('apply', '--whitespace=nowarn', path.join(__dirname, 'moon.patch'));
if (only !== '--patch-only') {
  for (const patch of ['claude.patch', 'runtime.patch', 'fallback.patch', 'instructions.patch', 'rotation.patch', 'image.patch', 'title-update.patch']) {
    run('apply', '--whitespace=error', path.join(__dirname, patch));
  }
  // The SDK is also vendored by the sample and built-in plugins.
  const zgx = path.join(src, 'apps/zgx');
  for (const dir of ['plugins-builtin', 'plugins-dev']) {
    for (const entry of fs.readdirSync(path.join(zgx, dir))) {
      const copy = path.join(zgx, dir, entry, 'zeron.luau');
      if (fs.existsSync(copy)) fs.copyFileSync(path.join(zgx, 'plugins-sdk/zeron.luau'), copy);
    }
  }
  fs.copyFileSync(path.join(__dirname, 'account_switch.luau'), path.join(zgx, 'ui/screens/plugins/account_switch.luau'));
  fs.copyFileSync(path.join(__dirname, 'claude_check.rs'), path.join(src, 'crates/engine/src/agent_accounts/claude_check.rs'));
  fs.copyFileSync(path.join(__dirname, 'instructions.rs'), path.join(src, 'crates/engine/src/moon_instructions.rs'));
}
fs.copyFileSync(path.join(__dirname, 'instructions.luau'), path.join(src, 'apps/zgx/ui/screens/settings/instructions.luau'));
fs.copyFileSync(path.join(__dirname, 'moon_rewind.rs'), path.join(src, 'crates/engine/src/moon_rewind.rs'));
fs.copyFileSync(path.join(__dirname, 'moon_transfer.rs'), path.join(src, 'apps/zgx/src/moon_transfer.rs'));
fs.copyFileSync(path.join(__dirname, 'moon_update.rs'), path.join(src, 'apps/zgx/src/moon_update.rs'));
fs.copyFileSync(path.join(__dirname, 'moon_local.rs'), path.join(src, 'apps/zgx/src/moon_local.rs'));
fs.copyFileSync(path.join(__dirname, 'moon_startup.rs'), path.join(src, 'apps/zgx/src/moon_startup.rs'));
fs.copyFileSync(path.join(__dirname, 'moon_history.rs'), path.join(src, 'apps/zgx/src/moon_history.rs'));
fs.copyFileSync(path.join(__dirname, 'moon_usage.rs'), path.join(src, 'crates/engine/src/moon_usage.rs'));
fs.copyFileSync(path.join(__dirname, 'moon.luau'), path.join(src, 'apps/zgx/ui/ds/moon.luau'));
fs.copyFileSync(path.join(__dirname, 'usage.luau'), path.join(src, 'apps/zgx/ui/screens/settings/usage.luau'));
fs.copyFileSync(path.join(__dirname, 'import.luau'), path.join(src, 'apps/zgx/ui/screens/settings/import.luau'));
fs.copyFileSync(path.join(__dirname, 'update.luau'), path.join(src, 'apps/zgx/ui/screens/shell/moon_update.luau'));
fs.copyFileSync(path.join(__dirname, 'trash.luau'), path.join(src, 'apps/zgx/ui/screens/settings/trash.luau'));
if (only !== '--patch-only') {
  require('./renderer.js')(src, git);
  fs.cpSync(path.join(__dirname, '../plugin/local-model'), plugin, { recursive: true });
  fs.cpSync(path.join(__dirname, '../plugin/account-switch'), switching, { recursive: true });
  execFileSync(process.execPath, [path.join(__dirname, 'rename.js'), src], { stdio: 'inherit' });
  // The fork tool descriptions in this patch use the final, branded text.
  run('apply', '--whitespace=error', path.join(__dirname, 'paste-navigation.patch'));
  run('apply', '--whitespace=error', path.join(__dirname, 'reboot-recovery.patch'));
}
let same = 0;
for (const { file, bytes, time } of before) {
  if (fs.existsSync(file) && fs.readFileSync(file).equals(bytes)) { fs.utimesSync(file, time, time); same += 1; }
}
console.log(`${same} of ${before.length} changed files are the same as last time`);
