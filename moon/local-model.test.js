// node moon/local-model.test.js [luau executable]
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { execFileSync } = require('node:child_process');
const dir = path.resolve(__dirname, '../plugin/local-model');
const manifest = JSON.parse(fs.readFileSync(path.join(dir, 'zeron-plugin.json'), 'utf8'));
const engine = manifest.settings.find(s => s.id === 'inference_engine');
assert.deepEqual(engine.options.map(o => o.value), ['llama.cpp', 'strata']);
assert.equal(manifest.settings.find(s => s.id === 'compact_at_percent').default, 75);
assert.equal(manifest.settings.find(s => s.id === 'max_tool_rounds').default, 0);
assert(manifest.permissions.includes('navigate'));
const sources = ['studio', 'studio_view', 'reading', 'format'].map(name =>
  'modules["./' + name + '"] = (function()\n' + fs.readFileSync(path.join(dir, name + '.luau'), 'utf8') + '\nend)()'
);
const tests = fs.readFileSync(path.join(__dirname, 'local-model.test.luau'), 'utf8');
const fixture = fs.mkdtempSync(path.join(os.tmpdir(), 'moon-local-model-'));
const script = path.join(fixture, 'test.luau');
try {
  fs.writeFileSync(script, tests.replace('-- PLUGIN_MODULES', () => sources.reverse().join('\n')));
  execFileSync(process.argv[2] || 'luau', [script], { stdio: 'inherit' });
} finally {
  fs.unlinkSync(script);
  fs.rmdirSync(fixture);
}
