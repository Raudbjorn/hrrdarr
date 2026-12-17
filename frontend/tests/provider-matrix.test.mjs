import assert from 'node:assert/strict';
import {readdir, readFile} from 'node:fs/promises';
import {dirname, join} from 'node:path';
import {fileURLToPath} from 'node:url';

const here=dirname(fileURLToPath(import.meta.url));
const matrix=JSON.parse(await readFile(join(here,'provider-matrix.json'),'utf8'));
const files=new Set(await readdir(here));

assert.equal(new Set(matrix.map(item=>item.name)).size,matrix.length,'provider names must be unique');
for (const item of matrix) {
  assert.match(item.name,/^[a-z0-9-]+$/);
  assert.ok(['http','json-rpc','xml-rpc'].includes(item.protocol),item.name);
  assert.deepEqual(item.domains,['tv','movies'],item.name);
  assert.ok(files.has(item.script),`missing provider browser script: ${item.script}`);
  const source=await readFile(join(here,item.script),'utf8');
  assert.match(source,/UI_FIXTURE_JSON|UI_URL/,`${item.script} is not a fixture-backed browser contract`);
}

const browserScripts=(await readdir(here)).filter(name=>name.endsWith('-provider-browser.mjs'));
assert.deepEqual(browserScripts.sort(),matrix.map(item=>item.script).sort(),'provider matrix must cover every provider browser script');
