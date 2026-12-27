// node moon/qol.test.js <prepared source> [luau executable]
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { execFileSync } = require('node:child_process');

if (!process.argv[2]) throw new Error('Supply a prepared Moon source checkout');
const ui = path.resolve(process.argv[2], 'apps/zgx/ui');
const modules = {
  Moon: 'ds/moon.luau', Usage: 'screens/settings/usage.luau',
  Sessions: 'account/sessions.luau', Material: 'ds/material.luau',
  Store: 'screens/chat/store.luau', Asks: 'screens/chat/asks.luau',
};
const body = Object.entries(modules).map(([name, file]) =>
  'local ' + name + ' = (function()\n' + fs.readFileSync(path.join(ui, file), 'utf8') + '\nend)()'
).join('\n');
const tests = fs.readFileSync(path.join(__dirname, 'qol.test.luau'), 'utf8');
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'moon-qol-'));
const script = path.join(dir, 'test.luau');
try {
  fs.writeFileSync(script, tests.replace('-- MODULES', () => body));
  execFileSync(process.argv[3] || 'luau', [script], { stdio: 'inherit' });
} finally {
  fs.unlinkSync(script);
  fs.rmdirSync(dir);
}
