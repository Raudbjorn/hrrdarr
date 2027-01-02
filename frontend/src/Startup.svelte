<script lang="ts">
  import { detectInterfaceLanguage, provideLanguage } from './lib/i18n';
  const startupLanguage = detectInterfaceLanguage(
    typeof navigator !== 'undefined'
      ? (navigator.languages?.length ? navigator.languages : [navigator.language])
      : undefined,
  );
  const tr = provideLanguage(() => startupLanguage);
  import { onMount, tick } from 'svelte';
  import App from './App.svelte';
  import { authStatus, enableInstalledSession, forgetSessionProof, getUiSettings, pendingProof, rememberPendingProof, sessionProofKey, sharedProof, shareSessionProof, resetOwner, setupOwner, signIn, signInBasic, signOut, startOidc } from './lib/api';
  import type { AuthStatus } from './lib/api.generated';
  import { onReconnect, watchConnection } from './lib/connection';

  const { installed }: { installed: boolean } = $props();
  type Stage = 'checking' | 'unavailable' | 'setup' | 'reset' | 'login' | 'loading' | 'ready' | 'leaving';
  let stage = $state<Stage>('checking');
  $effect(() => {
    if (stage !== 'ready') document.documentElement.lang = startupLanguage;
  });
  let username = $state('');
  let password = $state('');
  let hasSession = $state(false);
  let oidc = $state(false);
  let basic = $state(false);
  let useBasic = $state(false);
  let keep = $state(false);
  let setupToken = $state('');
  let message = $state('');
  let busy = $state(false);
  let away = $state(false);
  let initialSettings = $state.raw<Awaited<ReturnType<typeof getUiSettings>>>();
  let generation = 0;
  let sessionRefresh = 0;
  let resetField = $state<HTMLInputElement>();
  let usernameField = $state<HTMLInputElement>();

  async function switchAccessForm() {
    if (busy) return;
    useBasic = false;
    const recovering = stage === 'login';
    message = password = setupToken = '';
    stage = recovering ? 'reset' : 'login';
    await tick();
    (recovering ? resetField : usernameField)?.focus();
  }

  function expire(reason = 'Your session ended.') {
    ++generation;
    initialSettings = undefined;
    hasSession = false;
    stage = 'login';
    busy = false;
    password = setupToken = '';
    message = reason + ' Sign in again, then check any pending changes before trying them again.';
  }

  const ended = () => expire();

  async function refreshSession(expectedProof: string) {
    const token = ++sessionRefresh;
    const version = generation;
    const result = await authStatus();
    if (token !== sessionRefresh || version !== generation) return;
    if (stage !== 'ready' && stage !== 'loading') return;
    if (sharedProof() !== expectedProof) return;
    if (!result.ok) return;
    const next = result.data;
    basic = next?.basic === true;
    oidc = next?.oidc === true && location.protocol === 'https:';
    if (
      next?.configured === true &&
      next.authenticated === true &&
      typeof next.username === 'string' &&
      next.username.trim()
    ) {
      username = next.username;
      hasSession = next.session !== false;
    } else if (next?.authenticated === false) {
      forgetSessionProof(expectedProof);
      enableInstalledSession(null, ended);
      expire('Your session ended in another tab.');
    }
  }

  // The tabs of this browser share one session. Follow a sign-in or sign-out made in another tab.
  function sessionChanged(event: StorageEvent) {
    if (!installed || (event.key !== null && event.key !== sessionProofKey())) return;
    const proof = sharedProof();
    const inside = stage === 'ready' || stage === 'loading';
    if (proof && inside) {
      enableInstalledSession(proof, ended);
      void refreshSession(proof);
    } else if (proof && stage === 'login' && !busy) void check();
    else if (!proof && inside) {
      enableInstalledSession(null, ended);
      expire('Your session ended in another tab.');
    }
  }

  function loadPreferences() {
    stage = 'loading';
    const version = ++generation;
    void getUiSettings().then(result => {
      // A late response cannot replace an active draft, a sign-in screen or
      // preferences fetched by another session.
      if (version !== generation || stage !== 'loading') return;
      initialSettings = result;
      stage = 'ready';
    });
  }

  function skipPreferences() {
    initialSettings = { ok: false, error: 'Preferences skipped. Reload to edit settings.' };
    stage = 'ready';
  }

  function unavailable(reason: string) {
    enableInstalledSession(null, ended);
    stage = 'unavailable';
    message = reason;
  }

  function enter(status: AuthStatus) {
    basic = status?.basic === true;
    useBasic = false;
    oidc = status?.oidc === true && location.protocol === 'https:';
    if (status?.configured === true && status.authenticated === true && typeof status.username === 'string' &&
        status.username.trim() && typeof status.csrf_token === 'string' && status.csrf_token.trim()) {
      username = status.username;
      hasSession = status.session !== false;
      shareSessionProof(status.csrf_token);
      enableInstalledSession(status.csrf_token, ended);
      loadPreferences();
    } else if (status?.authenticated === false && typeof status.configured === 'boolean') {
      hasSession = false;
      enableInstalledSession(null, ended);
      stage = status.configured ? 'login' : 'setup';
    } else {
      unavailable('The server returned an invalid sign-in status.');
    }
  }

  async function check() {
    stage = 'checking';
    message = '';
    const oidcFailed = location.search === '?signin=oidc-failed';
    if (oidcFailed) history.replaceState(history.state, '', location.pathname + location.hash);
    // Returning from the identity provider, this tab holds the proof of the new session.
    const proofs = [...new Set([pendingProof(), sharedProof()])].filter(proof => proof !== null);
    let result;
    for (const proof of proofs.length ? proofs : [null]) {
      enableInstalledSession(proof, ended);
      result = await authStatus();
      if (!result.ok || result.data?.authenticated !== false) break;
      forgetSessionProof(proof);
    }
    if (result?.ok) {
      rememberPendingProof(null);
      enter(result.data);
      if (oidcFailed && result.data?.configured && result.data.authenticated === false) {
        message = 'OpenID Connect sign-in did not finish. Try again or sign in with your local account.';
      }
    } else unavailable('Could not check sign-in status. Check your connection and try again.');
  }

  const byteLength = (text: string) => new TextEncoder().encode(text).length;

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    const reset = stage === 'reset';
    const setup = stage === 'setup' || reset;
    username = username.trim();
    if (!username || byteLength(username) > 64 || /\p{Cc}/u.test(username)) {
      message = 'Use a username of 1 to 64 bytes without control characters.';
      return;
    }
    if (setup && !setupToken.trim()) {
      message = reset ? 'Enter the reset token from the .reset file.' : 'Enter the setup token from the .setup file.';
      return;
    }
    if (setup && (byteLength(password) < 12 || byteLength(password) > 256)) {
      message = 'Use a password of 12 to 256 bytes.';
      return;
    }
    if (!setup && useBasic && (username.includes(':') || byteLength(password) > 256)) {
      message = 'HTTP Basic requires a username without a colon and a password of at most 256 bytes.';
      return;
    }
    busy = true;
    message = '';
    const result = setup
      ? await (reset ? resetOwner : setupOwner)({ username, password, setup_token: setupToken.trim() })
      : await (useBasic ? signInBasic : signIn)({ username, password, keep });
    password = setupToken = '';
    busy = false;
    if (result.ok) enter(result.data);
    else if (!result.status || result.status >= 500 || result.status === 409) {
      unavailable('Could not confirm the account state. Check the status before submitting again.');
    } else {
      message = result.status === 429 ? 'Too many attempts. Wait before trying again.'
        : reset ? 'Reset failed. Check the one-use token, its expiry and your local connection.'
        : setup ? 'Setup failed. Check the setup token and use a direct localhost connection without a proxy.'
        : 'Sign-in failed. Check your username and password.';
    }
  }

  async function externalSignIn() {
    if (busy || !oidc || stage !== 'login') return;
    busy = true;
    message = password = '';
    const result = await startOidc(keep);
    // Back may restore this page without mounting it again.
    busy = false;
    const url = result.ok && typeof result.data?.authorization_url === 'string' &&
      URL.canParse(result.data.authorization_url) ? new URL(result.data.authorization_url) : null;
    if (!result.ok || url?.protocol !== 'https:' || url.username || url.password ||
        typeof result.data.csrf_token !== 'string' || !result.data.csrf_token.trim()) {
      message = 'Could not start OpenID Connect. Try again or sign in with your local account.';
    } else if (!rememberPendingProof(result.data.csrf_token)) {
      message = 'OpenID Connect requires tab storage. Allow it or sign in with your local account.';
    } else {
      location.assign(url.href);
    }
  }

  async function logout(everywhere = false) {
    if (stage !== 'ready') return;
    ++generation;
    stage = 'leaving';
    initialSettings = undefined;
    username = '';
    const proof = sharedProof();
    const result = await signOut(everywhere);
    if (result.ok && result.data?.authenticated === false) {
      forgetSessionProof(proof);
      enter(result.data);
    }
    else if (!result.ok && result.status === 401) message = 'Your session has ended.';
    else unavailable('Sign-out could not be confirmed. Check the session before leaving this device.');
  }

  onMount(() => {
    if (installed) void check();
    else loadPreferences();
    const unwatch = watchConnection(next => { away = next; });
    // A restart ends the session. Any signed-in read then opens the sign-in form.
    const forget = onReconnect(() => { if (stage === 'ready') void getUiSettings(); });
    return () => { unwatch(); forget(); };
  });
</script>

<svelte:window onstorage={sessionChanged} />

<svelte:head>
  {#if installed && stage !== 'ready'}
    <title>{stage === 'reset' ? tr('Reset administrator') : stage === 'setup' ? tr('Set up administrator') : tr('Sign in')} · hrrdarr</title>
  {/if}
</svelte:head>

<div class="connection" role="status">
  {#if away}<p>{tr("Can’t reach hrrdarr. Retrying…")} {#if stage === 'ready'}{tr("Information on this page may be out of date.")}{/if}</p>{/if}
</div>

{#if stage === 'ready' && initialSettings}
  <App {initialSettings} account={installed ? { username, session: hasSession, renamed: name => { ++sessionRefresh; username = name; }, logout: () => void logout(), logoutEverywhere: () => void logout(true), signIn: hasSession ? undefined : () => { ++generation; initialSettings = undefined; stage = 'login'; message = ''; } } : undefined} />
{:else if stage === 'loading'}
  <p role="status">{tr("Loading library preferences…")}</p>
  <button type="button" onclick={skipPreferences}>{tr("Continue with defaults")}</button>
{:else}
  <main class="access">
    <section aria-labelledby="access-title">
      <div class="wordmark">hrrdarr</div>
      {#if stage === 'checking' || stage === 'leaving'}
        <h1 id="access-title" role="status">{stage === 'checking' ? tr('Checking access…') : tr('Signing out…')}</h1>
      {:else if stage === 'unavailable'}
        <h1 id="access-title">{tr("Check access")}</h1>
        <p role="alert">{message}</p>
        <button type="button" onclick={check}>{tr("Check status")}</button>
      {:else}
        {@const reset = stage === 'reset'}
        {@const setup = stage === 'setup' || reset}
        <h1 id="access-title">{reset ? tr('Reset administrator') : setup ? tr('Set up administrator') : tr('Sign in')}</h1>
        <form onsubmit={submit}>
          {#if reset}
            <p id="reset-help">{tr("Connect directly on the server. Use the one-time token in the database’s")} <code>.reset</code> {tr("file within 15 minutes. Completing recovery signs out every session and revokes all application API keys.")}</p>
            <label>{tr("Reset token")}<input bind:this={resetField} required type="password" autocomplete="off" aria-describedby="reset-help" disabled={busy} bind:value={setupToken} /></label>
          {:else if setup}
            <p id="setup-help">{tr("Connect directly to hrrdarr on the server using localhost. Open the owner-only setup file beside your database. For")} <code>library.db</code>{tr(", use")} <code>library.db.setup</code>.</p>
            <label>{tr("Setup token")}<input required type="password" autocomplete="off" aria-describedby="setup-help" disabled={busy} bind:value={setupToken} /></label>
          {/if}
          <label>{setup ? 'Administrator username' : tr('Username')}<input bind:this={usernameField} required autocomplete="username" autocapitalize="none" spellcheck={false} disabled={busy} bind:value={username} /></label>
          <label>{setup ? tr('New password') : tr('Password')}
            <input type="password" required autocomplete={setup ? 'new-password' : 'current-password'} aria-describedby={setup ? 'password-help' : undefined} disabled={busy} bind:value={password} />
          </label>
          {#if !setup && basic}
            <label class="basic"><input type="checkbox" disabled={busy} bind:checked={useBasic} /> {tr("Use HTTP Basic for sign-in")}</label>
          {/if}
          {#if !setup}
            <label class="basic"><input type="checkbox" aria-describedby="keep-help" disabled={busy} bind:checked={keep} /> {tr("Keep me signed in")}</label>
            <small id="keep-help">{tr("For up to 30 days without use, also after a restart. Leave it off on a shared device.")}</small>
          {/if}
          {#if setup}<small id="password-help">{tr("Use 12 to 256 bytes. Some characters use more than one byte.")}</small>{/if}
          {#if message}<p role="alert">{message}</p>{/if}
          <button type="submit" class="primary" disabled={busy}>{busy ? tr('Please wait…') : reset ? tr('Reset account and revoke keys') : setup ? tr('Create administrator') : tr('Sign in')}</button>
          {#if reset || !setup}
            <button type="button" disabled={busy} onclick={switchAccessForm}>{reset ? tr('Back to sign in') : tr('Use a recovery token')}</button>
          {/if}
          {#if setup && message && !busy}<button type="button" onclick={check}>{tr("Check account status")}</button>{/if}
        </form>
        {#if !setup && oidc}
          <button type="button" onclick={externalSignIn} disabled={busy}>{tr("Sign in with OpenID Connect")}</button>
        {/if}
      {/if}
    </section>
  </main>
{/if}

<style>
  .connection{position:sticky;top:0;z-index:20}
  .connection p{padding:.6rem 1rem;text-align:center;font-weight:600;color:#4a2c00;background:#ffe3a8;border-bottom:1px solid #b7791f}
  .access{display:grid;place-items:center;min-height:100dvh;padding:1.25rem}
  section{width:min(100%,26rem);min-width:0;padding:clamp(1.25rem,5vw,2rem);background:white;border:1px solid #cbd5de;border-radius:.5rem}
  .wordmark{font-size:1.35rem;font-weight:800;letter-spacing:-.06em;color:var(--link, #245ba8)}
  h1{font-size:1.65rem;line-height:1.2;margin:.5rem 0 1.5rem}
  form,label{display:grid;gap:.4rem;min-width:0}
  form{gap:1rem}
  label{font-weight:600}
  .basic{display:flex;align-items:center;font-weight:400}
  .basic input{width:1.5rem;height:1.5rem}
  input{width:100%;min-width:0;font-weight:400}
  p{margin:0;overflow-wrap:anywhere}
  small{margin-top:-.65rem;color:var(--muted, #455f72)}
  [role="alert"]{color:var(--danger, #9b271e)}
  button{margin-top:.35rem;min-height:2.8rem}
</style>
