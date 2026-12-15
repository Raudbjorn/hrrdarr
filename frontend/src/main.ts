import { mount } from 'svelte';
import Startup from './Startup.svelte';

mount(Startup, {
  target: document.getElementById('app')!,
  props: { installed: document.querySelector('meta[name="hrrdarr-auth"][content="required"]') !== null },
});
