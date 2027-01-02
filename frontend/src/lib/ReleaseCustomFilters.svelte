<script lang="ts">
  import { onMount } from 'svelte';
  import { useTranslation } from './i18n';
  import {
    CUSTOM_FILTER_FIELDS,
    CUSTOM_FILTER_OPERATORS,
    MAX_CUSTOM_RELEASE_PRESETS,
    loadCustomReleaseFilters,
    saveCustomReleaseFilters,
    type CustomFilterField,
    type CustomFilterOperator,
    type CustomReleaseFilterPreset,
    type CustomReleaseRule,
  } from './release-filters';

  const tr = useTranslation();

  let {
    rules = $bindable<CustomReleaseRule[]>([]),
    match = $bindable<'all' | 'any'>('all'),
    onchange = () => {},
  }: {
    rules: CustomReleaseRule[];
    match: 'all' | 'any';
    onchange?: () => void;
  } = $props();

  let presets = $state<CustomReleaseFilterPreset[]>([]);
  let selectedPreset = $state('');
  let presetName = $state('');
  let status = $state('');
  let error = $state('');

  const activeCount = $derived(rules.filter(r => r.value.trim() !== '').length);

  function addRule() {
    if (rules.length >= 12) return;
    rules = [...rules, { field: 'title', operator: 'contains', value: '' }];
    onchange();
  }

  function updateRule(index: number, patch: Partial<CustomReleaseRule>) {
    rules = rules.map((rule, i) => (i === index ? { ...rule, ...patch } : rule));
    onchange();
  }

  function removeRule(index: number) {
    rules = rules.filter((_, i) => i !== index);
    onchange();
  }

  function clearRules() {
    rules = [];
    selectedPreset = '';
    status = 'Custom release filters cleared.';
    error = '';
    onchange();
  }

  function applyPreset(name: string) {
    selectedPreset = name;
    error = '';
    status = '';
    const found = presets.find(p => p.name === name);
    if (!found) return;
    match = found.match;
    rules = found.rules.map(r => ({ ...r }));
    presetName = found.name;
    status = `Applied custom filter "${found.name}".`;
    onchange();
  }

  function savePreset() {
    error = '';
    status = '';
    const name = presetName.trim();
    if (!name || name.length > 64) {
      error = 'Enter a filter name (1–64 characters).';
      return;
    }
    const cleanRules = rules.filter(r => r.value.trim() !== '').map(r => ({ ...r, value: r.value.trim() }));
    if (!cleanRules.length) {
      error = 'Add at least one non-empty rule before saving.';
      return;
    }
    const existing = presets.some(p => p.name.toLowerCase() === name.toLowerCase());
    if (!existing && presets.length >= MAX_CUSTOM_RELEASE_PRESETS) {
      error = `At most ${MAX_CUSTOM_RELEASE_PRESETS} saved release filters are allowed. Remove one before saving another.`;
      return;
    }
    const next = [
      ...presets.filter(p => p.name.toLowerCase() !== name.toLowerCase()),
      { name, match, rules: cleanRules },
    ].sort((a, b) => a.name.localeCompare(b.name));
    if (!saveCustomReleaseFilters(next)) {
      error = 'Could not save filter preset (storage unavailable or size limit exceeded). Rules still apply in this session.';
      return;
    }
    presets = next;
    selectedPreset = name;
    status = `Saved custom filter "${name}".`;
  }

  function deletePreset() {
    if (!selectedPreset) return;
    const next = presets.filter(p => p.name !== selectedPreset);
    saveCustomReleaseFilters(next);
    presets = next;
    status = `Removed custom filter "${selectedPreset}".`;
    selectedPreset = '';
    presetName = '';
  }

  onMount(() => {
    presets = loadCustomReleaseFilters();
  });
</script>

<details class="custom-filters">
  <summary>{tr('Custom release filters')}{#if activeCount} ({activeCount} {tr('active')}){/if}</summary>
  <div class="custom-body">
    <div class="row">
      <label>{tr('Custom filter match')}
        <select bind:value={match} onchange={onchange}>
          <option value="all">{tr('Match all rules')}</option>
          <option value="any">{tr('Match any rule')}</option>
        </select>
      </label>
      {#if presets.length}
        <label>{tr('Saved release filter')}
          <select value={selectedPreset} onchange={e => applyPreset(e.currentTarget.value)}>
            <option value="">{tr('Choose saved filter')}</option>
            {#each presets as preset (preset.name)}
              <option value={preset.name}>{preset.name}</option>
            {/each}
          </select>
        </label>
      {/if}
    </div>

    {#if rules.length}
      <ul class="rule-list" aria-label={tr('Custom release filter rules')}>
        {#each rules as rule, index (index)}
          <li class="rule-row">
            <label>{tr('Rule field')}
              <select
                aria-label={tr('Rule {0} field', { 0: index + 1 })}
                value={rule.field}
                onchange={e => updateRule(index, { field: e.currentTarget.value as CustomFilterField })}
              >
                {#each CUSTOM_FILTER_FIELDS as f (f.value)}
                  <option value={f.value}>{tr(f.label)}</option>
                {/each}
              </select>
            </label>
            <label>{tr('Rule operator')}
              <select
                aria-label={tr('Rule {0} operator', { 0: index + 1 })}
                value={rule.operator}
                onchange={e => updateRule(index, { operator: e.currentTarget.value as CustomFilterOperator })}
              >
                {#each CUSTOM_FILTER_OPERATORS as op (op.value)}
                  <option value={op.value}>{tr(op.label)}</option>
                {/each}
              </select>
            </label>
            <label>{tr('Rule value')}
              <input
                type="text"
                maxlength="120"
                aria-label={tr('Rule {0} value', { 0: index + 1 })}
                value={rule.value}
                oninput={e => updateRule(index, { value: e.currentTarget.value })}
                placeholder={tr('Value')}
              />
            </label>
            <button type="button" onclick={() => removeRule(index)}>{tr('Remove rule')} {index + 1}</button>
          </li>
        {/each}
      </ul>
    {/if}

    <div class="actions">
      <button type="button" disabled={rules.length >= 12} onclick={addRule}>{tr('Add filter rule')}</button>
      {#if rules.length}
        <button type="button" onclick={clearRules}>{tr('Clear custom filters')}</button>
      {/if}
    </div>

    <div class="preset-bar">
      <label>{tr('Custom release filter name')}
        <input type="text" maxlength="64" bind:value={presetName} placeholder={tr('e.g. Freeleech 1080p')} />
      </label>
      <button aria-keyshortcuts="Control+s Meta+s" type="button" onclick={savePreset}>{tr('Save custom release filter')}</button>
      {#if selectedPreset}
        <button type="button" onclick={deletePreset}>{tr('Delete saved release filter')}</button>
      {/if}
    </div>

    {#if status}<p role="status">{status}</p>{/if}
    {#if error}<p role="alert" class="error">{error}</p>{/if}
  </div>
</details>

<style>
  .custom-filters { border: 1px solid var(--line, #cbd5de); border-radius: .35rem; padding: .5rem .75rem; margin: .65rem 0; background: var(--panel, #f8fafc); color: var(--ink, inherit); }
  summary { cursor: pointer; font-weight: 600; }
  .custom-body { display: grid; gap: .65rem; margin-top: .6rem; }
  .row, .preset-bar, .actions { display: flex; flex-wrap: wrap; gap: .5rem; align-items: end; }
  .rule-list { list-style: none; padding: 0; margin: 0; display: grid; gap: .5rem; }
  .rule-row { display: flex; flex-wrap: wrap; gap: .5rem; align-items: end; padding: .5rem; border: 1px solid var(--line, #dce3e9); background: var(--panel, #fff); color: var(--ink, inherit); border-radius: .25rem; }
  label { display: grid; gap: .2rem; font-size: .88rem; min-width: 8rem; }
</style>
