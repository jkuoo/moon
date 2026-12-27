// Prepare a private copy of the locked GPU crate. Never modify Cargo's checkout.
// Keep the original coverage and vertical hinting, but let the existing cache
// choose quarter-pixel horizontal positions on Windows at 100-175% scaling.
const fs = require('fs');
const path = require('path');
const os = require('os');
const { execFileSync } = require('child_process');

module.exports = function prepareRenderer(src, git) {
  const app = path.join(src, 'apps/zgx');
  const lock = path.join(app, 'Cargo.lock');
  const manifest = path.join(app, 'Cargo.toml');
  const orig = fs.readFileSync(lock, 'utf8');
  const pin = /name = "zgx-gpu"\r?\nversion = "([^"]+)"\r?\n(source = "git\+(https:\/\/github.com\/zeronsh\/zgx)\?rev=[a-f0-9]+#([a-f0-9]{40})"\r?\n)/.exec(orig);
  if (!pin) throw Error('Check Moon renderer against the new zgx revision');
  const [, version, source, url, rev] = pin;
  const root = path.join(process.env.CARGO_HOME || path.join(os.homedir(), '.cargo'), 'git/checkouts');
  function locate() {
    for (const name of fs.existsSync(root) ? fs.readdirSync(root) : []) {
      if (!name.startsWith('zgx-')) continue;
      const dir = path.join(root, name, rev.slice(0, 7));
      if (fs.existsSync(dir) && execFileSync(git, ['-C', dir, 'rev-parse', 'HEAD'], {encoding:'utf8'}).trim() === rev) return dir;
    }
  }
  if (!locate()) execFileSync('cargo', ['fetch', '--locked'], {cwd:app, stdio:'inherit'});
  const base = locate();
  if (!base) throw Error('Missing locked zgx source');
  const input = path.join(base, 'crates/zgx-gpu');
  const output = path.join(app, 'moon-gpu');
  function write(file, data) {
    if (fs.existsSync(file) && fs.readFileSync(file).equals(Buffer.from(data))) return;
    fs.mkdirSync(path.dirname(file), {recursive:true});
    fs.writeFileSync(file, data);
  }
  const files = execFileSync(git, ['-C', input, 'ls-files', '-z', 'src', 'build.rs'], {encoding:'utf8'}).split('\0').filter(Boolean);
  for (const file of files) {
    let data = fs.readFileSync(path.join(input, file));
    if (file === 'src/lib.rs') {
      const old = 'let sharp = scale < SHARP_TEXT_BELOW;';
      if (!data.includes(old)) throw Error('Review zgx glyph placement before updating Moon');
      data = data.toString().replace(old,'let sharp = !cfg!(target_os = "windows") && scale < SHARP_TEXT_BELOW;');
    }
    write(path.join(output, file), data);
  }
  const pkg = fs.readFileSync(path.join(input, 'Cargo.toml'), 'utf8').split('[dev-dependencies]')[0]
    .replace('version.workspace = true', 'version = "' + version + '"')
    .replace('edition.workspace = true', 'edition = "2024"')
    .replace('license.workspace = true', 'license = "MIT"')
    .replace(/^(repository\.workspace|rust-version\.workspace|readme) = .*$/gm, '')
    .replace(/path = "[^"]+"/g, 'git = "' + url + '", rev = "' + rev + '"');
  write(path.join(output, 'Cargo.toml'), pkg + '\n[workspace]\n');
  write(manifest, fs.readFileSync(manifest, 'utf8') + '\n[patch."' + url + '"]\nzgx-gpu = { path = "moon-gpu" }\n');
  write(lock, orig.replace(pin[0], pin[0].replace(source, '')));
};
