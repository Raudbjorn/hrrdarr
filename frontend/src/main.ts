import { mount } from 'svelte';
import App from './App.svelte';
import { getUiSettings } from './lib/api';

const target = document.getElementById('app')!;
const status = document.createElement('p');
status.setAttribute('role','status');
status.textContent = 'Loading library preferences…';
const skip = document.createElement('button');
skip.textContent = 'Continue with defaults';
target.replaceChildren(status, skip);

// Mount exactly once using the current hash. A late response must never replace
// a routed detail page or a draft started while preferences were unavailable.
const fallback = new Promise<Awaited<ReturnType<typeof getUiSettings>>>(resolve => {
  skip.onclick = () => resolve({ok:false, error:'Preferences skipped. Reload to edit settings.'});
});
void Promise.race([getUiSettings(), fallback]).then(initialSettings => {
  target.replaceChildren();
  mount(App, { target, props: { initialSettings } });
});
