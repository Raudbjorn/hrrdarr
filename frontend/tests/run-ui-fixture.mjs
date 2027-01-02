// Run one connected browser journey against the built UI and its own Rust fixture.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { access, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { createInterface } from 'node:readline';

const journey = process.argv[2];
assert.ok(process.argv.length === 3 && /^[a-z0-9-]+$/.test(journey), 'Expected one browser journey');
await access(join(import.meta.dirname, journey + '-browser.mjs'));
process.umask(0o077);
const frontend = dirname(import.meta.dirname);
await access(join(frontend, 'dist/index.html'));
const { preview } = await import('vite');

// Start the exact executable directly so a timeout cannot orphan a child of Cargo.
function buildFixture() {
  const build = execFileSync('cargo', [
    'test', '--locked', '--test', 'library_ui_fixture', '--no-run', '--message-format=json-render-diagnostics',
  ], {
    cwd: dirname(frontend), encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'],
    timeout: 30 * 60_000, maxBuffer: 8 * 1024 * 1024,
  });
  const targets = build.trim().split('\n').map(line => JSON.parse(line))
    .filter(row => row.target?.name === 'library_ui_fixture' && row.executable);
  assert.equal(targets.length, 1, 'Expected exactly one library_ui_fixture test executable');
  return targets[0].executable;
}
const executable = process.env.HRRDARR_UI_FIXTURE_BINARY || buildFixture();

async function runJourney(fixture) {
  const ui = await preview({
    root: frontend, configFile: false, envDir: false,
    preview: {
      host: '127.0.0.1', port: 0, cors: false,
      proxy: { '/api': fixture.api, '/feed': fixture.api },
    },
  });
  try {
    const address = ui.httpServer.address();
    assert.equal(address.address, '127.0.0.1');
    const browser = spawn(process.execPath, [join(import.meta.dirname, `${journey}-browser.mjs`)], {
      stdio: 'inherit', timeout: (journey === 'library' ? 20 : 10) * 60_000,
      env: {
        ...process.env, UI_URL: `http://127.0.0.1:${address.port}`,
        UI_FIXTURE_JSON: JSON.stringify(fixture), UI_SCRATCH: fixture.scratch,
        UI_TV_ROOT: fixture.tv_path, UI_MOVIE_ROOT: fixture.movie_path,
        UI_ALTERNATE_PROVIDER_ORIGIN: fixture.alternate_provider_origin,
        UI_PROVIDER_ORIGIN: fixture.provider_origin, UI_METADATA_ORIGIN: fixture.metadata,
      },
    });
    const [code, signal] = await once(browser, 'exit');
    assert.equal(code, 0, `${journey} exited with ${signal ?? code}`);
  } finally {
    await ui.close();
  }
}

const root = await mkdtemp(join(tmpdir(), 'hrrdarr-ui-'));
const child = spawn(executable, ['--ignored', '--nocapture', '--exact', 'library_ui_fixture'], {
  cwd: dirname(frontend), stdio: ['ignore', 'pipe', 'inherit'],
  env: { HOME: root, TMPDIR: root, PATH: process.env.PATH,
    ...(journey === 'manual-import' ? {HRRDARR_UI_PAUSE_COMMANDS:'1'} : {}) },
});
const exited = new Promise(resolve => child.once('close', resolve));
const startup = setTimeout(() => child.kill('SIGKILL'), 60_000);
let shutdown;
try {
  await once(child, 'spawn');
  const lines = createInterface({ input: child.stdout });
  for await (const line of lines) {
    const match = /\bUI_FIXTURE (\{.*\})$/.exec(line);
    if (!match) continue;
    clearTimeout(startup);
    const fixture = JSON.parse(match[1]);
    assert.equal(dirname(fixture.scratch), root);
    assert.equal(fixture.shutdown, join(fixture.scratch, 'shutdown'));
    assert.equal(fixture.tv_path, join(fixture.scratch, 'tv'));
    assert.equal(fixture.movie_path, join(fixture.scratch, 'movies'));
    for (const url of [fixture.api, fixture.provider_origin, fixture.alternate_provider_origin, fixture.list_origin, fixture.metadata]) assert.match(url, /^http:\/\/127\.0\.0\.1:\d+$/);
    shutdown = fixture.shutdown;
    await runJourney(fixture);
    break;
  }
  assert.ok(shutdown, 'Rust fixture did not report its manifest');
} finally {
  clearTimeout(startup);
  const force = setTimeout(() => child.kill('SIGKILL'), 10_000);
  try {
    if (shutdown) await writeFile(shutdown, '', { flag: 'wx' });
    else child.kill('SIGKILL');
  } finally {
    await exited;
    clearTimeout(force);
    await rm(root, { recursive: true, force: true });
  }
}
assert.equal(await exited, 0, 'Rust fixture failed to shut down cleanly');
