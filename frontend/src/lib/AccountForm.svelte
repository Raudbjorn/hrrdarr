<script lang="ts">
  import { useTranslation } from './i18n';
  import { changeAccount } from './api';
  import { accountChange, accountProblem, accountRefusal } from './account';

  const tr = useTranslation();

  const { username, renamed, logoutEverywhere }: { username: string; renamed: (username: string) => void; logoutEverywhere: () => void } = $props();
  let open = $state(false);
  let name = $state('');
  let current = $state('');
  let next = $state('');
  let repeated = $state('');
  let busy = $state(false);
  let error = $state('');
  let notice = $state('');

  function reset() {
    current = next = repeated = '';
  }

  function toggle() {
    open = !open;
    name = username;
    error = notice = '';
    reset();
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    notice = '';
    name = name.trim();
    const draft = { username, name, current, next, repeated };
    error = accountProblem(draft);
    if (error) return;
    busy = true;
    const result = await changeAccount(accountChange(draft));
    busy = false;
    reset();
    if (!result.ok) {
      error = accountRefusal(result.status, result.error, result.code);
      return;
    }
    notice = 'Account changed. Every other session was signed out.';
    open = false;
    renamed(result.data.username ?? name);
  }
</script>

<p>{tr("Signed in as")} <strong>{username}</strong>.</p>
{#if notice}<p role="status">{tr(notice)}</p>{/if}
<button type="button" aria-expanded={open} disabled={busy} onclick={toggle}>{open ? tr('Cancel') : tr('Change username or password')}</button>
<button type="button" disabled={busy} onclick={logoutEverywhere}>{tr("Sign out everywhere")}</button>
{#if open}
  <form onsubmit={submit} aria-label={tr("Change username or password")} aria-busy={busy}>
    <label>{tr("Username")}<input required autocomplete="username" autocapitalize="none" spellcheck={false} disabled={busy} bind:value={name} /></label>
    <label>{tr("Current password")}<input type="password" required autocomplete="current-password" disabled={busy} bind:value={current} /></label>
    <label>{tr("New password")}<input type="password" autocomplete="new-password" aria-describedby="account-password-help" disabled={busy} bind:value={next} /></label>
    <label>{tr("Repeat new password")}<input type="password" autocomplete="new-password" required={!!next} disabled={busy} bind:value={repeated} /></label>
    <small id="account-password-help">{tr("12 to 256 bytes. Leave both empty to keep the current password. Every other session is signed out.")}</small>
    {#if error}<p role="alert">{tr(error)}</p>{/if}
    <button aria-keyshortcuts="Control+s Meta+s" type="submit" class="primary" disabled={busy}>{busy ? tr('Saving…') : tr('Save account')}</button>
  </form>
{/if}

<style>
  form{display:grid;gap:.9rem;max-width:26rem;margin-top:1rem}
  label{display:grid;gap:.35rem;font-weight:600}
  input{width:100%;min-width:0;font-weight:400}
  small{color:var(--muted, #455f72)}
  [role="alert"]{color:var(--danger, #9b271e);margin:0}
  form button{justify-self:start}
</style>
