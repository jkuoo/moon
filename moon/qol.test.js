// node moon/qol.test.js <prepared source> [luau executable]
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { execFileSync } = require('node:child_process');

if (!process.argv[2]) throw new Error('Supply a prepared Moon source checkout');
const ui = path.resolve(process.argv[2], 'apps/zgx/ui');
const modules = {
  Instructions: 'screens/settings/instructions.luau',
  Update: 'screens/shell/moon_update.luau', Moon: 'ds/moon.luau', Usage: 'screens/settings/usage.luau',
  Sessions: 'account/sessions.luau', Material: 'ds/material.luau',
  Store: 'screens/chat/store.luau', Asks: 'screens/chat/asks.luau',
};
const body = Object.entries(modules).map(([name, file]) =>
  'local ' + name + ' = (function()\n' + fs.readFileSync(path.join(ui, file), 'utf8') + '\nend)()'
).join('\n');
// Exercise the production selection logic without mounting a desktop window.
function section(file, start, end) {
  const text = fs.readFileSync(path.join(ui, file), 'utf8').replace(/\r\n/g, '\n');
  const from = text.indexOf(start), to = text.indexOf(end, from + start.length);
  if (from < 0 || to < 0) throw new Error('Missing picker section in ' + file);
  return text.slice(from, to);
}
const picker = section('screens/chat/composer.luau', 'local MOON_AGENT =', 'local function equal(')
  + '\nlocal function dropdown(props, shown_id, shown_model, by_id, tab, expanded) return {\n'
  + section('ds/model_picker.luau', 'on_choose = function(v: string)\n\t\t\tlocal previous = shown_id()', 'on_escape = function(): boolean')
  + '\n} end\n';
const controls = section('ds/icon_button.luau', 'function M.StopGlyph(', '\nreturn M')
  + section('ds/dropdown.luau', 'local function word_start(', 'local function hint_shown(')
  + '\nlocal function hasMark(chosen_mark, chosen_svg)\n'
  + section('ds/dropdown.luau', 'return chosen_mark() ~= nil or', '\n')
  + '\nend\n';
const tests = fs.readFileSync(path.join(__dirname, 'qol.test.luau'), 'utf8');
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'moon-qol-'));
const script = path.join(dir, 'test.luau');
try {
  fs.writeFileSync(script, tests.replace('-- MODULES', () => body).replace('-- PICKER', () => picker)
    .replace('-- CONTROLS', () => controls));
  execFileSync(process.argv[3] || 'luau', [script], { stdio: 'inherit' });
  const rotation = fs.readFileSync(path.join(__dirname, 'rotation.test.luau'), 'utf8');
  const plugin = fs.readFileSync(path.join(ui, '../plugins-builtin/account-switch/init.luau'), 'utf8');
  fs.writeFileSync(script, rotation.replace('-- ROTATION', () => plugin));
  execFileSync(process.argv[3] || 'luau', [script], { stdio: 'inherit' });
  const navigation = fs.readFileSync(path.join(__dirname, 'navigation.test.luau'), 'utf8');
  const layout = fs.readFileSync(path.join(ui, 'ds/composer_layout.luau'), 'utf8');
  const logic = 'local Layout = (function()\n' + layout + '\nend)()\n'
    + section('screens/chat/shared.luau', 'function M.paste_text', 'function M.attach_pasted_image')
    + section('screens/chat/carried.luau', 'function M.pack(', 'function M.text(')
    + section('screens/shell/sidebar.luau', 'local function matches(', 'local shelf = ui.computed');
  fs.writeFileSync(script, navigation.replace('-- NAVIGATION', () => logic));
  execFileSync(process.argv[3] || 'luau', [script], { stdio: 'inherit' });
} finally {
  fs.unlinkSync(script);
  fs.rmdirSync(dir);
}
