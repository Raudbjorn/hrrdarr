import { mount } from 'svelte';
import App from './App.svelte';
import { getUiSettings } from './lib/api';
const target = document.getElementById('app')!;
target.setAttribute('role','status');
target.textContent = 'Loading library preferences…';
void getUiSettings().then(initialSettings => {
  target.removeAttribute('role');
  target.replaceChildren();
  mount(App, { target, props: { initialSettings } });
});
