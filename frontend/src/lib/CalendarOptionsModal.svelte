<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import { useTranslation } from './i18n';
  import { defaultCalendarDisplayOptions, type CalendarDisplayOptions } from './calendar-options';

  const tr = useTranslation();

  let {
    options,
    onsave,
    onclose,
  }: {
    options: CalendarDisplayOptions;
    onsave: (next: CalendarDisplayOptions) => void;
    onclose: () => void;
  } = $props();

  let dialog: HTMLDialogElement;
  let draft = $state<CalendarDisplayOptions>(untrack(() => ({ ...options })));

  function apply() {
    onsave({ ...draft });
    dialog.close();
  }

  function resetDefaults() {
    draft = defaultCalendarDisplayOptions();
  }

  onMount(() => {
    dialog.showModal();
  });
</script>

<dialog bind:this={dialog} class="calendar-options-dialog" aria-labelledby="calendar-options-title" {onclose}>
  <header class="modal-header">
    <h2 id="calendar-options-title">{tr('Calendar options')}</h2>
    <button type="button" onclick={() => dialog.close()}>{tr('Close')}</button>
  </header>
  <form onsubmit={(e) => { e.preventDefault(); apply(); }}>
    <fieldset>
      <legend>{tr('Event layout and visibility')}</legend>
      <label class="option-row">
        <input type="checkbox" bind:checked={draft.collapseMultipleEpisodes} />
        <span>
          <strong>{tr('Collapse multiple episodes')}</strong>
          <small>{tr('Group consecutive or same-day episodes of the same series and season into one card.')}</small>
        </span>
      </label>
      <label class="option-row">
        <input type="checkbox" bind:checked={draft.showCoverArt} />
        <span>
          <strong>{tr('Show cover art')}</strong>
          <small>{tr('Display series and movie poster thumbnails on calendar entries.')}</small>
        </span>
      </label>
      <label class="option-row">
        <input type="checkbox" bind:checked={draft.showEpisodeInfo} />
        <span>
          <strong>{tr('Show episode and release info')}</strong>
          <small>{tr('Display episode numbers, titles, release details, and summaries when available.')}</small>
        </span>
      </label>
      <label class="option-row">
        <input type="checkbox" bind:checked={draft.fullColorEvents} />
        <span>
          <strong>{tr('Full-color events')}</strong>
          <small>{tr('Fill calendar cards with high-contrast semantic status colors instead of a left accent stripe.')}</small>
        </span>
      </label>
    </fieldset>

    <fieldset>
      <legend>{tr('Status and marker icons')}</legend>
      <label class="option-row">
        <input type="checkbox" bind:checked={draft.showFinaleIcon} />
        <span>
          <strong>{tr('Show finale and premiere icons')}</strong>
          <small>{tr('Display icons for season openers and season, midseason, or series finales.')}</small>
        </span>
      </label>
      <label class="option-row">
        <input type="checkbox" bind:checked={draft.showSpecialIcon} />
        <span>
          <strong>{tr('Show special episode icon')}</strong>
          <small>{tr('Highlight season 0 special episodes with a distinct icon.')}</small>
        </span>
      </label>
      <label class="option-row">
        <input type="checkbox" bind:checked={draft.showCutoffUnmetIcon} />
        <span>
          <strong>{tr('Show cutoff unmet icon')}</strong>
          <small>{tr('Mark downloaded episodes and movies whose file quality is still below the profile cutoff.')}</small>
        </span>
      </label>
    </fieldset>

    <footer class="modal-footer">
      <button type="button" onclick={resetDefaults}>{tr('Reset defaults')}</button>
      <button type="button" onclick={() => dialog.close()}>{tr('Cancel')}</button>
      <button aria-keyshortcuts="Control+s Meta+s" type="submit" class="primary">{tr('Save options')}</button>
    </footer>
  </form>
</dialog>

<style>
  .calendar-options-dialog {
    width: min(38rem, 94vw);
    max-height: 90vh;
    border: 1px solid var(--line, #cbd5de);
    border-radius: .5rem;
    padding: 1.25rem;
    color: var(--ink, #15212b);
    background: var(--panel, #fff);
    overflow: auto;
  }
  .calendar-options-dialog::backdrop { background: #10233588; }
  .modal-header {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 1rem;
    border-bottom: 1px solid var(--line, #dce3e9);
    padding-bottom: .65rem;
    margin-bottom: 1rem;
  }
  .modal-header h2 { margin: 0; font-size: 1.2rem; }
  form { display: grid; gap: 1rem; }
  fieldset {
    display: grid;
    gap: .55rem;
    margin: 0;
    padding: .75rem .9rem;
    border: 1px solid var(--line, #dce3e9);
    border-radius: .35rem;
  }
  legend { font-weight: 700; padding: 0 .35rem; }
  .option-row {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: .6rem;
    align-items: start;
    padding: .25rem 0;
    cursor: pointer;
    min-height: 2.5rem;
  }
  .option-row input {
    width: 1.15rem;
    height: 1.15rem;
    margin: .2rem 0 0;
  }
  .option-row span { display: grid; gap: .15rem; }
  .option-row small { color: var(--muted, #475569); font-weight: 400; }
  .modal-footer {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: .6rem;
    padding-top: .5rem;
    border-top: 1px solid var(--line, #dce3e9);
  }
</style>
