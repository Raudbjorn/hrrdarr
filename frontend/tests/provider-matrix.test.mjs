import assert from 'node:assert/strict';
import {readdir, readFile} from 'node:fs/promises';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';

const here=dirname(fileURLToPath(import.meta.url));
const matrix=JSON.parse(await readFile(join(here,'provider-matrix.json'),'utf8'));
const files=new Set(await readdir(here));

// Reasoning: watch-folder/blackhole clients (torrentblackhole, usenetblackhole, pneumatic) use
// local filesystem handoff rather than HTTP/RPC, and Tribler is TV-only per backend schema
// (`src/providers/administration.rs::label_template`).
const VALID_PROTOCOLS=new Set(['http','json-rpc','xml-rpc','filesystem']);
const TV_ONLY=new Set(['tribler']);

assert.equal(new Set(matrix.map(item=>item.name)).size,matrix.length,'provider names must be unique');
for (const item of matrix) {
  assert.match(item.name,/^[a-z0-9-]+$/);
  assert.ok(VALID_PROTOCOLS.has(item.protocol),item.name);
  assert.deepEqual(item.domains,TV_ONLY.has(item.name)?['tv']:['tv','movies'],item.name);
  assert.ok(files.has(item.script),`missing provider browser script: ${item.script}`);
  const source=await readFile(join(here,item.script),'utf8');
  assert.match(source,/UI_FIXTURE_JSON|UI_URL/,`${item.script} is not a fixture-backed browser contract`);
}

const browserScripts=(await readdir(here)).filter(name=>name.endsWith('-provider-browser.mjs'));
assert.deepEqual(browserScripts.sort(),matrix.map(item=>item.script).sort(),'provider matrix must cover every provider browser script');
