// Owned installed listener only. Inherit no operator database, proxy or provider settings.
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { createInterface } from 'node:readline';

export async function withInstalledServer({ root, executable, database, key, inspect, metadata, basic = false, supervised = false }, run) {
  const child = spawn(executable, supervised ? ['--supervise'] : [], {
    cwd: root,
    stdio: ['ignore', 'pipe', 'pipe'],
    env: {
      ...(basic ? { HRRDARR_BASIC_LOGIN: 'true' } : {}),
      ...(metadata ? { HRRDARR_TEST_METADATA_ORIGIN: metadata } : {}),
      HOME: root,
      TMPDIR: root,
      PATH: process.env.PATH,
      HRRDARR_PROVIDER_KEY: key,
      HRRDARR_DATABASE_PATH: database,
      HRRDARR_BIND: '127.0.0.1:0',
    },
  });
  const exited = new Promise((resolve) => child.once('close', resolve));
  await once(child, 'spawn');
  const lines = createInterface({ input: child.stdout });
  let output = '',
    overflow = false,
    localCatalog = false;
  function capture(chunk) {
    output += chunk;
    if (output.length > 1024 * 1024) {
      child.kill('SIGKILL');
      output = output.slice(-1024);
      overflow = true;
    }
  }
  child.stdout.on('data', capture);
  child.stderr.on('data', capture);
  let timeout = setTimeout(() => child.kill('SIGKILL'), 30_000);
  let generation = 0;
  let stopped = false;
  try {
    for await (const line of lines) {
      if (line === 'event=metadata_fixture_enabled') localCatalog = true;
      const match = /^hrrdarr listening on (http:\/\/127\.0\.0\.1:\d+)$/.exec(line);
      if (match) {
        clearTimeout(timeout);
        // Older builds silently ignore fixture configuration. Never let the
        // first catalogue query escape to a production metadata service.
        if (metadata && !localCatalog) throw Error('Missing local metadata support');
        await run(match[1], generation++);
        if (supervised) {
          timeout = setTimeout(() => child.kill('SIGKILL'), 30_000);
          if (generation === 1) continue;
          if (await exited !== 0) throw Error('Supervised shutdown failed');
          stopped = true;
        }
        return;
      }
    }
    throw Error('Listener unavailable');
  } finally {
    clearTimeout(timeout);
    lines.close();
    if (!stopped) child.kill('SIGTERM');
    const force = setTimeout(() => child.kill('SIGKILL'), 8_000);
    try {
      await exited;
    } finally {
      clearTimeout(force);
      inspect(output);
      if (overflow) throw Error('Installed process output exceeded test limit');
    }
  }
}
