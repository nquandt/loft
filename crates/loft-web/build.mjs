// Builds the web app into target/site and serves it on this computer only.
//   node crates/loft-web/build.mjs          build, then serve http://127.0.0.1:8790/
//   node crates/loft-web/build.mjs build    build only
//   node crates/loft-web/build.mjs serve    serve only
// Settings from the environment:
//   ORIGIN=https://…   the public address. Needed behind a login wall such as Cloudflare Access:
//                      Safari loads a manifest without the login cookie, so the page carries it.
//   LOFT_SITE=https://… the address in invite links, if it is not ORIGIN or https://loft.femur.dev
//   OUT=folder         another place than target/site
//   PORT=8790          for the server
//   LOGIN_WALL=1       the server acts like a login wall, for tests
// Needs Node and Rust. It gets its other tools itself, once, into target/web-tools.
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { extname, join, resolve } from 'node:path';
import { brotliCompressSync, constants, gzipSync } from 'node:zlib';

const here = import.meta.dirname;
const root = resolve(here, '../..');
const target = resolve(root, process.env.CARGO_TARGET_DIR ?? 'target');
const tools = join(root, 'target/web-tools');
const site = resolve(process.env.OUT ?? join(root, 'target/site'));
const command = process.argv[2] ?? 'all';
const run = (program, args, env = {}) => execFileSync(program, args, { cwd: root, stdio: 'inherit', env: { ...process.env, ...env } });
const hash = (data) => createHash('sha256').update(data).digest('hex');

// Names with a hash never change their content. Everything else is checked at each start.
const HEADERS = {
  'x-content-type-options': 'nosniff',
  'referrer-policy': 'no-referrer',
  'x-robots-tag': 'noindex',
  'content-security-policy': "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; "
    + "img-src 'self' data: blob:; media-src blob:; font-src 'self' data: blob:; manifest-src 'self' data:; "
    // The network has relays at many addresses. Without ORIGIN it is a test on this computer.
    + `connect-src 'self' https: wss:${process.env.ORIGIN ? '' : ' http://127.0.0.1:* ws://127.0.0.1:*'}; `
    + "worker-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
};
const cacheFor = (name) => /\.[0-9a-f]{12}\.(js|wasm)$/.test(name) ? 'public, max-age=31536000, immutable'
  // Cloudflare tells browsers to keep other scripts for hours, also with no-cache.
  : ['sw.js', 'version.json'].includes(name) ? 'no-store' : 'no-cache';

async function download(url, sha256, folder) {
  if (existsSync(folder)) return;
  console.log(`getting ${url}`);
  const response = await fetch(url);
  if (!response.ok) throw new Error(`${url}: ${response.status}`);
  const data = Buffer.from(await response.arrayBuffer());
  if (hash(data) !== sha256) throw new Error(`${url} is not the expected file`);
  const fresh = `${folder}.new`;
  rmSync(fresh, { recursive: true, force: true });
  mkdirSync(fresh, { recursive: true });
  writeFileSync(join(fresh, 'archive.tgz'), data);
  execFileSync('tar', ['xzf', 'archive.tgz', '--strip-components=1'], { cwd: fresh });
  rmSync(join(fresh, 'archive.tgz'));
  renameSync(fresh, folder);
}

function wasmBindgen() {
  const version = /name = "wasm-bindgen"\nversion = "([^"]+)"/.exec(readFileSync(join(root, 'Cargo.lock'), 'utf8').replaceAll('\r', ''))[1];
  const folder = join(tools, `wasm-bindgen-${version}`);
  const program = join(folder, 'bin', process.platform === 'win32' ? 'wasm-bindgen.exe' : 'wasm-bindgen');
  if (!existsSync(program)) run('cargo', ['install', 'wasm-bindgen-cli', '--version', version, '--locked', '--root', folder, '--target-dir', join(tools, 'build')]);
  return program;
}

async function wasmOpt() {
  const folder = join(tools, 'binaryen-133');
  await download('https://github.com/WebAssembly/binaryen/releases/download/version_133/binaryen-version_133-node.tar.gz',
    '3507aedecef25c46f2889530a7da304677e97122869274125f782b586cb508ab', folder);
  return join(folder, 'wasm-opt.js');
}

// `ring`, below iroh, has C code. Apple's clang cannot make wasm.
async function cForWasm() {
  const tree = execFileSync('cargo', ['tree', '-p', 'loft-web', '--target', 'wasm32-unknown-unknown', '-e', 'normal', '--prefix', 'none'], { cwd: root, encoding: 'utf8' });
  if (!/^ring v/m.test(tree) || process.env.CC_wasm32_unknown_unknown) return {};
  const builds = {
    'darwin-arm64': ['arm64-macos', '257b6c4cf1fa06006418c59e7c53a5ccf7d7020a8f18698ddef5550c17db3109'],
    'darwin-x64': ['x86_64-macos', '6499bc021cfe4d9130505ea54e3fa2334c994db8839051fb400eefbbe55f3b52'],
    'linux-arm64': ['arm64-linux', '9f80f1cf1a9fcbcd205a9ac1f0a73b3e979b1f21a91838969429a4fd6401c76d'],
    'linux-x64': ['x86_64-linux', '92848e3c1e3ba924d88489232ab916af7e7ff143ae9dd5f0e437ee0ba4e88d72'],
  };
  const build = builds[`${process.platform}-${process.arch}`];
  if (!build) throw new Error('set CC_wasm32_unknown_unknown to a clang that can make wasm');
  const folder = join(tools, 'wasi-sdk-35');
  await download(`https://github.com/WebAssembly/wasi-sdk/releases/download/wasi-sdk-35/wasi-sdk-35.0-${build[0]}.tar.gz`, build[1], folder);
  return {
    CC_wasm32_unknown_unknown: join(folder, 'bin/clang'),
    AR_wasm32_unknown_unknown: join(folder, 'bin/llvm-ar'),
    CFLAGS_wasm32_unknown_unknown: '--target=wasm32-unknown-unknown',
  };
}

async function build() {
  mkdirSync(tools, { recursive: true });
  run('cargo', ['build', '--profile', 'web', '-p', 'loft-web', '-p', 'loft-worker', '-p', 'loft-scan', '--target', 'wasm32-unknown-unknown'], {
    ...await cForWasm(),
    ...(process.env.ORIGIN && { LOFT_SITE: process.env.LOFT_SITE ?? new URL(process.env.ORIGIN).origin }),
  });
  const fresh = `${site}.new`;
  rmSync(fresh, { recursive: true, force: true });
  mkdirSync(fresh, { recursive: true });
  const [bindgen, optimize] = [wasmBindgen(), await wasmOpt()];
  // A service worker is one classic script: Safari loads its imports without the login cookie.
  for (const [crate, name, kind] of [['loft-web', 'loft', 'web'], ['loft-worker', 'worker', 'no-modules'], ['loft-scan', 'scan', 'web']]) {
    run(bindgen, ['--target', kind, '--no-typescript', '--out-dir', fresh, '--out-name', name, join(target, `wasm32-unknown-unknown/web/${crate}.wasm`)]);
    const wasm = join(fresh, `${name}_bg.wasm`);
    run(process.execPath, [optimize, '-Oz', '--enable-bulk-memory', '--enable-bulk-memory-opt', '--enable-nontrapping-float-to-int', '--enable-sign-ext',
      '--enable-reference-types', '--enable-multivalue', '--enable-mutable-globals', '--enable-simd', wasm, '-o', wasm]);
  }
  cpSync(join(here, 'web'), fresh, { recursive: true });

  const read = (name) => readFileSync(join(fresh, name), 'utf8');
  const write = (name, text) => writeFileSync(join(fresh, name), text);
  const seal = (name) => {
    const [, stem, end] = /^(.+)(\.\w+)$/.exec(name);
    const sealed = `${stem}.${hash(readFileSync(join(fresh, name))).slice(0, 12)}${end}`;
    renameSync(join(fresh, name), join(fresh, sealed));
    return sealed;
  };
  const change = (name, pairs) => {
    let text = read(name);
    for (const [from, to] of pairs) {
      if (!text.includes(from)) throw new Error(`${name} has no ${from}`);
      text = text.replace(from, () => to);
    }
    write(name, text);
  };
  const [glue, code, worker] = [seal('loft.js'), seal('loft_bg.wasm'), seal('worker_bg.wasm')];
  change('host.js', [["'./loft.js'", `'./${glue}'`], ["'loft_bg.wasm'", `'${code}'`]]);
  // The day is for people, the rest names the content. Any change makes a new version.
  const parts = ['camera.js', 'scan.js', 'scan_bg.wasm', 'host.js', 'update.js', 'call.js', 'video.js', 'files.js', 'relay-audio.js', 'worklet.js', 'index.html', 'sw.js', 'manifest.webmanifest', 'icon-180.png', 'icon-192.png'];
  const version = `${new Date().toISOString().slice(0, 10)}-${hash([glue, code, worker, process.env.ORIGIN, ...parts.map((name) => hash(readFileSync(join(fresh, name))))].join()).slice(0, 6)}`;
  const update = seal('update.js');
  const worklet = seal('worklet.js');
  change('relay-audio.js', [["'worklet.js'", `'${worklet}'`]]);
  const relayAudio = seal('relay-audio.js');
  change('call.js', [["'./relay-audio.js'", `'./${relayAudio}'`]]);
  const call = seal('call.js');
  const video = seal('video.js');
  const files = seal('files.js');
  // The page loads them only when someone scans. The service worker keeps them, so that a page still
  // finds its own after an update of the site.
  const [scan, scanCode] = [seal('scan.js'), seal('scan_bg.wasm')];
  change('camera.js', [["'./scan.js'", `'./${scan}'`], ["'scan_bg.wasm'", `'${scanCode}'`]]);
  const camera = seal('camera.js');
  change('host.js', [["'./camera.js'", `'./${camera}'`], ["'./call.js'", `'./${call}'`], ["'./video.js'", `'./${video}'`], ["'./update.js'", `'./${update}'`], ["'./files.js'", `'./${files}'`], ['__VERSION__', version]]);
  write('version.json', JSON.stringify({ version }));
  const host = seal('host.js');
  change('index.html', [['src="host.js"', `src="${host}"`]]);
  if (process.env.ORIGIN) {
    const absolute = (path) => new URL(path, `${process.env.ORIGIN}/`).href;
    const manifest = JSON.parse(read('manifest.webmanifest'));
    for (const name of ['id', 'start_url', 'scope']) manifest[name] = absolute(manifest[name]);
    for (const icon of manifest.icons) icon.src = absolute(icon.src);
    change('index.html', [['href="manifest.webmanifest"', `href="data:application/manifest+json,${encodeURIComponent(JSON.stringify(manifest))}"`]]);
  }
  const kept = [glue, code, host, update, call, files, camera, scan, scanCode, relayAudio, worklet, worker, 'icon-180.png', 'icon-192.png'].map((name) => `/${name}`);
  change('sw.js', [["['__FILES__']", JSON.stringify(kept)], ["'__WORKER__'", `'/${worker}'`], ["'__WORKER__'", `'/${worker}'`]]);
  write('sw.js', `${read('sw.js')}\n${read('worker.js')}`);
  rmSync(join(fresh, 'worker.js'));
  change('sw.js', [['__VERSION__', version]]);
  // For hosts of static files that read this file, such as Cloudflare Pages.
  write('_headers', ['/*', ...Object.entries(HEADERS).map(([name, value]) => `  ${name}: ${value}`),
    ...[glue, code, host, update, call, files, relayAudio, worklet, worker, camera, scan, scanCode, 'sw.js', 'version.json'].flatMap((name) => [`/${name}`, `  cache-control: ${cacheFor(name)}`]), ''].join('\n'));

  for (const name of readdirSync(fresh).filter((n) => /\.(wasm|js|html)$/.test(n))) {
    const data = readFileSync(join(fresh, name));
    const br = brotliCompressSync(data, { params: { [constants.BROTLI_PARAM_QUALITY]: 11, [constants.BROTLI_PARAM_SIZE_HINT]: data.length } });
    const gz = gzipSync(data, { level: 9 });
    write(`${name}.br`, br);
    write(`${name}.gz`, gz);
    console.log(`${name}: ${[data, gz, br].map((d) => `${Math.ceil(d.length / 1024)} KiB`).join(', gzip ').replace(/, gzip ([^,]+)$/, ', brotli $1')}`);
  }
  rmSync(site, { recursive: true, force: true });
  renameSync(fresh, site);
  console.log(`version ${version} is in ${site}`);
}

function serve() {
  const types = { '.html': 'text/html; charset=utf-8', '.js': 'text/javascript', '.json': 'application/json', '.wasm': 'application/wasm', '.png': 'image/png', '.svg': 'image/svg+xml', '.webmanifest': 'application/manifest+json' };
  const port = Number(process.env.PORT ?? 8790);
  createServer((request, response) => {
    let path;
    try { path = decodeURIComponent(new URL(request.url, 'http://x').pathname); } catch { path = ''; }
    const name = path === '/' ? 'index.html' : path.slice(1);
    // Only plain files of the site: no folders, and not the helpers for other hosts.
    const file = /^[\w-]+(\.[\w-]+)+$/.test(name) && !/\.(br|gz)$/.test(name) ? join(site, name) : '';
    if (!file || !statSync(file, { throwIfNoEntry: false })?.isFile()) return response.writeHead(404, HEADERS).end('Not found');
    if (process.env.LOGIN_WALL && !/login=ok/.test(request.headers.cookie ?? '')) {
      console.log('no login:', path);
      return response.writeHead(302, { location: 'https://login.invalid/' }).end();
    }
    const accepted = request.headers['accept-encoding'] ?? '';
    const packed = [['br', '.br'], ['gzip', '.gz']].find(([code, end]) => accepted.includes(code) && existsSync(file + end));
    response.writeHead(200, {
      ...HEADERS,
      'content-type': types[extname(file)] ?? 'application/octet-stream',
      'cache-control': cacheFor(name),
      vary: 'accept-encoding',
      ...(packed && { 'content-encoding': packed[0] }),
    });
    response.end(request.method === 'HEAD' ? undefined : readFileSync(file + (packed?.[1] ?? '')));
  }).listen(port, '127.0.0.1', () => console.log(`http://127.0.0.1:${port}/  (add ?demo=1 to look around)`));
}

if (command !== 'serve') await build();
if (command !== 'build') serve();
