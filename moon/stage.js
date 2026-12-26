// Puts the built Moon together into a folder that runs, the way Zeron's own
// scripts/package-windows.ps1 does (that script needs PowerShell 7).
//
//   node moon/stage.js <zeron source folder> <output folder> <zeron version>
//
// Expects target/release/zeron.exe (the engine) and apps/zgx/target/release/zeron-zgx.exe
// (the window) in the source folder, and our own programs in this workspace's target/release.
'use strict';
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');
const { execFileSync } = require('child_process');

const [src, out, version] = process.argv.slice(2);
if (!src || !out || !version) {
  console.error('usage: node stage.js <zeron source folder> <output folder> <version>');
  process.exit(2);
}
if (fs.existsSync(out)) {
  console.error(`${out} already exists; remove it or choose another folder`);
  process.exit(2);
}

const sha = (data) => crypto.createHash('sha256').update(data).digest('hex');
const byBytes = (a, b) => Buffer.compare(Buffer.from(a), Buffer.from(b));
const run = (exe, arg) => execFileSync(exe, [arg], { encoding: 'utf8', windowsHide: true, timeout: 20000 }).trim();

function copyTree(from, to, skip) {
  fs.mkdirSync(to, { recursive: true });
  for (const entry of fs.readdirSync(from, { withFileTypes: true })) {
    if (skip(entry.name)) continue;
    const a = path.join(from, entry.name);
    const b = path.join(to, entry.name);
    if (entry.isDirectory()) copyTree(a, b, skip);
    else fs.copyFileSync(a, b);
  }
}

function listFiles(root, prefix = '') {
  const found = [];
  for (const entry of fs.readdirSync(path.join(root, prefix), { withFileTypes: true })) {
    const rel = prefix ? `${prefix}/${entry.name}` : entry.name;
    if (entry.isDirectory()) found.push(...listFiles(root, rel));
    else found.push(rel);
  }
  return found.sort(byBytes);
}

const digests = (root) => Object.fromEntries(listFiles(root).map((f) => [f, sha(fs.readFileSync(path.join(root, f)))]));

// The engine only trusts the built-in plugins when this digest matches the one
// compiled into it (crates/engine/build.rs).
function builtinsDigest(all) {
  const parts = [Buffer.from('zeron-builtins-v1\n')];
  const field = (text) => {
    const bytes = Buffer.from(text);
    const length = Buffer.alloc(8);
    length.writeBigUInt64LE(BigInt(bytes.length));
    parts.push(length, bytes);
  };
  for (const id of Object.keys(all).sort(byBytes)) {
    for (const file of Object.keys(all[id]).sort(byBytes)) {
      field(id);
      field(file);
      field(all[id][file]);
    }
  }
  return sha(Buffer.concat(parts));
}

const engine = path.join(src, 'target/release/zeron.exe');
const app = path.join(src, 'apps/zgx/target/release/zeron-zgx.exe');
for (const [name, exe] of [['engine', engine], ['window', app]]) {
  const said = run(exe, '--version');
  if (said !== `zeron ${version}`) throw new Error(`the ${name} says "${said}", expected "zeron ${version}"`);
}

const ours = ['harness-agent.exe', 'llamactl.exe'].map((name) => path.join(__dirname, '../target/release', name));
const cli = path.join(__dirname, '../target/release/moon.exe');
// The engine protocol keeps its upstream version. The release version is the
// one users see in the installer, About, Windows file properties and the CLI.
const installer = fs.readFileSync(path.join(__dirname, 'moon.iss'), 'utf8');
const release = installer.match(/^#define AppVersion "(\d+\.\d+\.\d+)"/m)?.[1];
if (!release) throw new Error('Missing Moon release version in moon.iss');
const about = fs.readFileSync(path.join(src, 'apps/zgx/ui/screens/settings/about.luau'), 'utf8');
if (about.match(/^M\.MOON = "([^"]+)"/m)?.[1] !== release) throw new Error(`Expected Moon ${release} in About`);
if (run(cli, '--version') !== `moon ${release}`) throw new Error(`Rebuild the Moon ${release} terminal client`);
if (process.platform === 'win32') {
  for (const exe of [app, engine]) {
    const metadata = execFileSync('powershell.exe', ['-NoProfile', '-NonInteractive', '-Command',
      '$v = (Get-Item -LiteralPath $env:MOON_CHECK_EXE).VersionInfo; $v.FileVersion; $v.ProductVersion'],
    { env: { ...process.env, MOON_CHECK_EXE: exe }, encoding: 'utf8', windowsHide: true, timeout: 20000 });
    if (metadata.trim().split(/\r?\n/).join(' ') !== `${release} ${release}`) {
      throw new Error(`Rebuild ${path.basename(exe)} with Moon ${release} in zeron.rc`);
    }
  }
}
for (const exe of [...ours, cli]) {
  if (fs.readFileSync(exe).includes('VCRUNTIME140.dll')) throw new Error(`${exe} needs Microsoft's runtime; it should have it built in`);
}

// Zeron's two programs need Microsoft's C++ runtime, which not every PC has. Microsoft
// allows shipping these files beside a program, so each folder with one gets them.
const runtime = ['msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll'];
function runtimeFolder() {
  const studio = 'C:/Program Files (x86)/Microsoft Visual Studio';
  const found = [];
  for (const release of fs.readdirSync(studio)) {
    for (const edition of ['BuildTools', 'Community', 'Professional', 'Enterprise']) {
      const redist = path.join(studio, release, edition, 'VC/Redist/MSVC');
      if (!fs.existsSync(redist)) continue;
      for (const v of fs.readdirSync(redist)) {
        const x64 = path.join(redist, v, 'x64');
        if (!fs.existsSync(x64)) continue;
        for (const crt of fs.readdirSync(x64)) if (/^Microsoft\.VC\d+\.CRT$/.test(crt)) found.push(path.join(x64, crt));
      }
    }
  }
  if (!found.length) throw new Error("Microsoft's C++ runtime files weren't found in Visual Studio's folder");
  return found.sort().pop();
}

const files = path.join(out, 'beta', version);
fs.mkdirSync(path.join(files, 'engine'), { recursive: true });
fs.copyFileSync(app, path.join(out, 'zeron.exe'));
fs.mkdirSync(path.join(out, 'bin'));
fs.copyFileSync(cli, path.join(out, 'bin/moon.exe'));
fs.copyFileSync(engine, path.join(files, 'engine/zeron.exe'));
const crt = runtimeFolder();
for (const name of runtime) {
  fs.copyFileSync(path.join(crt, name), path.join(out, name));
  fs.copyFileSync(path.join(crt, name), path.join(files, 'engine', name));
}
fs.mkdirSync(path.join(files, 'tools'));
for (const exe of ours) fs.copyFileSync(exe, path.join(files, 'tools', path.basename(exe)));
// Zeron needs this file and an https address in it. ".invalid" can never exist, so
// Moon never replaces itself with the official Zeron.
fs.writeFileSync(path.join(out, 'zeron-update.json'), '{"releases_url":"https://updates.invalid/releases"}\n');
for (const name of ['LICENSE', 'THIRD_PARTY_NOTICES.md']) fs.copyFileSync(path.join(src, name), path.join(out, name));
copyTree(path.join(src, 'assets/fonts/licenses'), path.join(out, 'licenses/fonts'), () => false);
for (const name of fs.readdirSync(path.join(src, 'apps/zgx/fonts'))) {
  if (name.endsWith('-OFL.txt')) fs.copyFileSync(path.join(src, 'apps/zgx/fonts', name), path.join(out, 'licenses/fonts', name));
}
fs.copyFileSync(path.join(src, 'crates/voice/NOTICE.md'), path.join(out, 'licenses/speech-models.txt'));

const ui = path.join(files, 'ui');
copyTree(path.join(src, 'apps/zgx/ui'), ui, (name) => ['.zgx', '.lock', '.DS_Store'].includes(name));
fs.rmSync(path.join(ui, 'tests'), { recursive: true, force: true });

const plugins = path.join(files, 'plugins-builtin');
copyTree(path.join(src, 'apps/zgx/plugins-builtin'), plugins, (name) => name.startsWith('.'));
const builtins = {};
const builtinsSha = {};
for (const id of fs.readdirSync(plugins).sort(byBytes)) {
  fs.copyFileSync(path.join(src, 'apps/zgx/plugins-sdk/zeron.luau'), path.join(plugins, id, 'zeron.luau'));
  builtinsSha[id] = digests(path.join(plugins, id));
  builtins[id] = Object.keys(builtinsSha[id]);
}

const uiSha = digests(ui);
fs.writeFileSync(
  path.join(files, 'package-manifest.json'),
  JSON.stringify(
    {
      engine_version: version,
      engine_sha256: sha(fs.readFileSync(path.join(files, 'engine/zeron.exe'))),
      ui: Object.keys(uiSha),
      ui_sha256: uiSha,
      builtins,
      builtins_sha256: builtinsSha,
    },
    null,
    2,
  ),
);

const staged = builtinsDigest(builtinsSha);
const embedded = run(engine, '--builtin-plugins-digest');
if (staged !== embedded) throw new Error(`built-in plugins do not match the engine: ${staged} against ${embedded}`);
console.log(`Put together in ${out}: ${Object.keys(uiSha).length} interface files, plugins: ${Object.keys(builtins).join(', ')}`);
