// One view of whether the server answers. Reads that fail while it is away wait here and run again
// once it is back, so a page needs no error of its own. Writes never wait: their outcome is unknown.

const PROBE_TIMEOUT_MS = 5_000;
const FIRST_RETRY_MS = 1_000;
const MAX_RETRY_MS = 15_000;

export type Probe = (signal: AbortSignal) => Promise<Response>;

const watchers = new Set<(away: boolean) => void>();
const returns = new Set<() => void>();
let away = false;
let checking: Promise<boolean> | undefined;

/** Calls back with the current state and on each change. */
export function watchConnection(callback: (away: boolean) => void): () => void {
  watchers.add(callback);
  callback(away);
  return () => { watchers.delete(callback); };
}

/** Calls back each time the server answers again after an outage. */
export function onReconnect(callback: () => void): () => void {
  returns.add(callback);
  return () => { returns.delete(callback); };
}

/** A reverse proxy's own error page means it could not reach hrrdarr, whose errors are JSON. */
export function gatewayFailure(response: Response) {
  const type = response.headers.get('content-type')?.split(';')[0].trim();
  return [502, 504].includes(response.status) ? type !== 'application/json' : response.status === 503 && type === 'text/html';
}

async function answers(probe: Probe) {
  try { return !gatewayFailure(await probe(AbortSignal.timeout(PROBE_TIMEOUT_MS))); }
  catch { return false; }
}

/** Waits, or returns early when the browser regains its network or the tab is shown again. */
function pause(ms: number) {
  return new Promise<void>(resolve => {
    const wake = () => {
      clearTimeout(timer);
      globalThis.removeEventListener?.('online', wake);
      globalThis.document?.removeEventListener('visibilitychange', shown);
      resolve();
    };
    const shown = () => { if (!document.hidden) wake(); };
    const timer = setTimeout(wake, ms);
    globalThis.addEventListener?.('online', wake);
    globalThis.document?.addEventListener('visibilitychange', shown);
  });
}

function set(next: boolean) {
  away = next;
  for (const callback of [...watchers]) callback(next);
}

async function untilAnswered(probe: Probe) {
  if (await answers(probe)) return false;
  set(true);
  let delay = FIRST_RETRY_MS;
  do {
    await pause(delay);
    delay = Math.min(delay * 2, MAX_RETRY_MS);
  } while (!await answers(probe));
  set(false);
  for (const callback of [...returns]) callback();
  return true;
}

/** Resolves once the server answers. True means it was away. Every caller shares one check. */
export function serverReturned(probe: Probe): Promise<boolean> {
  // Nobody would see why a read is waiting.
  if (!watchers.size) return Promise.resolve(false);
  return checking ??= untilAnswered(probe).finally(() => { checking = undefined; });
}
