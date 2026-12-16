// Puts Moon's name where Zeron's was shown: text in quotes that people (or the model) read.
// Code, comments, file names, addresses and credits keep "Zeron".
//
//   node moon/rename.js <zeron source folder>
//
// Run it once, after moon.patch is applied to a clean copy of Zeron's source.
'use strict';
const fs = require('fs');
const path = require('path');
const root = process.argv[2];
if (!root) { console.error('usage: node rename.js <zeron source folder>'); process.exit(2); }

const NAME = /(?<![A-Za-z0-9_./\\@-])Zeron(?![A-Za-z0-9_])/g;
// Said as they are: Zeron's own layouts, its Mac files, and the credit.
const KEEP = /Zeron v\d|Zeron\.app|Zeron Engine|[Bb]uilt on Zeron|Zeron developers|zeronsh\[bot\]/;
const swap = (text) => (KEEP.test(text) ? text : text.replace(NAME, 'Moon'));

let changed = 0;
function rewrite(file, fn) {
  const before = fs.readFileSync(file, 'utf8');
  const after = fn(before);
  if (after !== before) { fs.writeFileSync(file, after); changed++; }
}
function* walk(dir) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    if (['target', 'tests', 'demos', 'examples', '.git'].includes(e.name)) continue;
    const p = path.join(dir, e.name);
    if (e.isDirectory()) yield* walk(p); else yield p;
  }
}

// Calls fn on every quoted text in Rust or Luau source, leaving the rest alone.
function strings(source, lang, fn) {
  let out = '', i = 0;
  const n = source.length;
  const take = (end) => { out += source.slice(i, end); i = end; };
  const to = (mark, from) => { const at = source.indexOf(mark, from); return at < 0 ? n : at + mark.length; };
  while (i < n) {
    const two = source.substr(i, 2), c = source[i];
    if (lang === 'rust' && two === '//') take(to('\n', i));
    else if (lang === 'rust' && two === '/*') take(to('*/', i + 2));
    else if (lang === 'luau' && two === '--') { const m = /^--\[(=*)\[/.exec(source.slice(i, i + 12)); take(m ? to(`]${m[1]}]`, i) : to('\n', i)); }
    else if (lang === 'rust' && c === "'") { const m = /^'(\\u\{[0-9a-fA-F]+\}|\\x..|\\.|[^\\'])'/.exec(source.slice(i, i + 14)); take(i + (m ? m[0].length : 1)); }
    else if (lang === 'rust' && /[br]/.test(c) && !/[A-Za-z0-9_]/.test(source[i - 1] || ' ') && /^b?r#*"/.test(source.slice(i, i + 8))) {
      const open = /^b?r(#*)"/.exec(source.slice(i, i + 8));
      const end = to('"' + open[1], i + open[0].length);
      out += fn(source.slice(i, end)); i = end;
    } else if (lang === 'luau' && /^\[=*\[/.test(source.slice(i, i + 8))) { const m = /^\[(=*)\[/.exec(source.slice(i, i + 8)); take(to(`]${m[1]}]`, i)); }
    else if (c === '"' || (lang === 'luau' && (c === "'" || c === '`'))) {
      let j = i + 1;
      while (j < n && source[j] !== c) j += source[j] === '\\' ? 2 : 1;
      out += fn(source.slice(i, j + 1)); i = j + 1;
    } else take(i + 1);
  }
  return out;
}

const zgx = path.join(root, 'apps/zgx');
// 1. Translations: the values only.
for (const file of [...walk(path.join(zgx, 'ui/locales')), ...walk(path.join(zgx, 'plugins-builtin'))].filter((f) => f.endsWith('.json'))) {
  rewrite(file, (text) => text.split('\n').map((line) => {
    const m = /^(\s*(?:"[^"]*"\s*:\s*)?)(.*)$/s.exec(line);
    return m[1] + (/^\s*"author"/.test(line) ? m[2] : swap(m[2])
      .replace('"by Zeron"', '"built in"').replace('"by Moon"', '"built in"').replace('"Zeroning"', '"Orbiting"'));
  }).join('\n'));
}
// 2. Interface scripts. ui.raw's notes say where a number came from, so they stay.
for (const file of [...walk(path.join(zgx, 'ui')), ...walk(path.join(zgx, 'plugins-builtin'))]) {
  if (!file.endsWith('.luau') || /(fixture|_stub|zeron)\.luau$/.test(file)) continue;
  rewrite(file, (text) => text.split(/(?<=\n)/).some((l) => l.includes('Zeron'))
    ? strings(text, 'luau', (s) => (/^.Zeron's (?!engine|interface|folder|shortcuts|MCP)/.test(s) ? s : swap(s).replace('"Zeroning"', '"Orbiting"')))
    : text);
}
// 3. Messages in the programs, up to each file's tests.
for (const dir of ['apps/zgx/src', 'apps/zeron/src', ...['cli', 'client', 'engine', 'harness', 'launch', 'mcp', 'notify', 'plugin-guard', 'preview', 'proto', 'update', 'voice'].map((c) => `crates/${c}/src`)]) {
  const full = path.join(root, dir);
  if (!fs.existsSync(full)) continue;
  for (const file of walk(full)) {
    if (!file.endsWith('.rs') || /(_tests?|tests|errors|official|retired_themes|templates|template_packages|commit_credit)\.rs$/.test(file)) continue;
    rewrite(file, (text) => {
      const m = /\n#\[cfg\((?:all\()?test\b[^\n]*\n(?:#\[[^\n]*\n)*(?:pub(?:\([a-z]+\))? )?mod \w+ \{/.exec(text);
      const end = m ? m.index : text.length;
      return strings(text.slice(0, end), 'rust', swap) + text.slice(end);
    });
  }
}
console.log(`${changed} files changed`);
