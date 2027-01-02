<script lang="ts">
  import { onMount } from 'svelte';
  import { confirmDialog, type ActiveConfirmRequest } from './confirm-dialog';
  import { useTranslation } from './i18n';

  const tr = useTranslation();
  let dialog: HTMLDialogElement;
  let current = $state.raw<ActiveConfirmRequest | null>(null);

  onMount(() => {
    const unsubscribe = confirmDialog.subscribe(request => { current = request; });
    return () => { unsubscribe(); confirmDialog.clear(); };
  });

  $effect(() => {
    if (!current) return;
    dialog.showModal();
    dialog.focus();
  });

  function answer(accepted: boolean) {
    if (!current) return;
    dialog.close();
    if (current.opener?.isConnected) current.opener.focus();
    confirmDialog.settle(current.id, accepted);
  }

  function keydown(event: KeyboardEvent) {
    if (event.isComposing || event.repeat) return;
    if (event.key === 'Enter' && event.target === dialog) {
      event.preventDefault();
      answer(true);
    }
    if (event.key === 'Tab') {
      const [cancel, confirm] = dialog.querySelectorAll('button');
      if (event.shiftKey && event.target !== confirm) { event.preventDefault(); confirm.focus(); }
      if (!event.shiftKey && event.target === confirm) { event.preventDefault(); cancel.focus(); }
    }
  }
</script>

<dialog bind:this={dialog} aria-labelledby="confirm-title" aria-describedby="confirm-message"
  oncancel={event => { event.preventDefault(); answer(false); }} onkeydown={keydown}>
  {#if current}
    <h2 id="confirm-title">{tr(current.title)}</h2>
    <p id="confirm-message">{current.message}</p>
    <div>
      <button onclick={() => answer(false)}>{tr(current.cancelLabel)}</button>
      <button class="primary" class:danger={current.tone === 'danger'} onclick={() => answer(true)}>{tr(current.confirmLabel)}</button>
    </div>
  {/if}
</dialog>

<style>
  dialog { width:min(30rem,90vw); padding:1.4rem; color:var(--ink,#192632); background:var(--panel,white); border:1px solid var(--line,#52606d); border-radius:.5rem }
  dialog::backdrop { background:rgb(12 23 35 / 60%) }
  h2 { margin-top:0 }
  p { white-space:pre-wrap; overflow-wrap:anywhere; max-height:50vh; overflow:auto }
  div { display:flex; gap:.75rem; justify-content:end }
  button.danger { background:#9b281d; color:white }
</style>
