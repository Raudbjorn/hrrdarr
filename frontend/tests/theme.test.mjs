import assert from 'node:assert/strict';
import {readdirSync,readFileSync} from 'node:fs';
import {test} from 'node:test';

test('component text on inherited backgrounds uses theme colours',()=>{
  const src=new URL('../src/',import.meta.url);
  const failures=[];
  for(const file of readdirSync(src,{recursive:true})){
    if(!file.endsWith('.svelte'))continue;
    const source=readFileSync(new URL(file,src),'utf8');
    const css=source.match(/<style\b[^>]*>([\s\S]*?)<\/style>/)?.[1]??'';
    for(const [,selector,rule] of css.matchAll(/([^{}]+)\{([^{}]*)\}/g)){
      // Fixed foreground/background pairs such as the calendar day count are self-contained.
      if(/(?:^|;)\s*color\s*:\s*#/i.test(rule) && !/(?:^|;)\s*background(?:-color)?\s*:\s*(?:#|white\b)/i.test(rule))
        failures.push(file+' '+selector.trim());
    }
  }
  assert.deepEqual(failures,[]);
});
