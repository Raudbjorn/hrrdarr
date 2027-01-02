<script lang="ts">
  import { tick } from 'svelte';
  import { useTranslation } from '../../lib/i18n';
  import type { MediaDomain, QualityDefinition, QualityProfileLeafInput } from '../../lib/api.generated';
  import {
    dissolve,
    moveItem,
    moveLeaf,
    moveLeafToRootAt,
    reorderDisplay,
    setAllowed,
    type Draft,
    type Root,
  } from '../../lib/profile-draft';

  const tr = useTranslation();

  let {
    draft,
    domain,
    catalog,
    disabled = false,
    ondirty = () => {},
  }: {
    draft: Draft;
    domain: MediaDomain;
    catalog: QualityDefinition[];
    disabled?: boolean;
    ondirty?: () => void;
  } = $props();

  type DragPayload =
    | { kind: 'root'; wireIndex: number }
    | { kind: 'leaf'; groupWireIndex: number; childWireIndex: number };

  let dragging = $state<DragPayload | null>(null);
  let dropTarget = $state<string | null>(null);
  let grabbed = $state<{ id: string; snapshot: Root[]; cutoff: string } | null>(null);
  let announcement = $state('');

  const title = (qualityId: number) =>
    catalog.find((d) => d.quality.id === qualityId)?.title ?? `Unknown quality ${qualityId}`;

  const rootName = (root: Root) =>
    root.item.kind === 'quality' ? title(root.item.quality_id) : root.item.name;

  // Display highest-priority-first (wire index N-1 at top, wire index 0 at bottom).
  const displayRoots = $derived(
    draft.roots.map((root, wireIndex) => ({ root, wireIndex })).reverse(),
  );

  function displayLeaves(items: QualityProfileLeafInput[]) {
    return items.map((leaf, wireIndex) => ({ leaf, wireIndex })).reverse();
  }

  function childAllowed(rootWireIndex: number) {
    const item = draft.roots[rootWireIndex]?.item;
    if (item?.kind === 'group') {
      item.allowed = item.items.some((l) => l.allowed);
    }
    ondirty();
  }

  function announce(text: string) {
    announcement = '';
    queueMicrotask(() => {
      announcement = text;
    });
  }

  async function focusHandle(id: string) {
    await tick();
    const button = document.querySelector<HTMLButtonElement>(`button[data-drag-id="${id}"]`);
    button?.focus();
  }

  function moveRootVisual(wireIndex: number, delta: -1 | 1) {
    const name = rootName(draft.roots[wireIndex]);
    draft.roots = reorderDisplay(draft.roots, wireIndex, delta);
    ondirty();
    const nextWire = wireIndex + (delta === -1 ? 1 : -1);
    const rank = draft.roots.length - nextWire;
    announce(`${name} moved to priority ${rank} of ${draft.roots.length}.`);
  }

  function moveLeafVisual(groupWireIndex: number, childWireIndex: number, delta: -1 | 1) {
    const root = draft.roots[groupWireIndex];
    if (!root || root.item.kind !== 'group') return;
    const leaf = root.item.items[childWireIndex];
    root.item.items = reorderDisplay(root.item.items, childWireIndex, delta);
    ondirty();
    const nextWire = childWireIndex + (delta === -1 ? 1 : -1);
    const rank = root.item.items.length - nextWire;
    announce(`${title(leaf.quality_id)} moved to position ${rank} in ${root.item.name}.`);
  }

  function onHandleKeydown(
    event: KeyboardEvent,
    id: string,
    info: { kind: 'root'; wireIndex: number } | { kind: 'leaf'; groupWireIndex: number; childWireIndex: number },
  ) {
    if (disabled) return;
    if (event.key === ' ' || event.key === 'Enter') {
      event.preventDefault();
      if (grabbed?.id === id) {
        grabbed = null;
        announce('Dropped item.');
      } else {
        grabbed = {
          id,
          snapshot: structuredClone($state.snapshot(draft.roots)),
          cutoff: draft.cutoff,
        };
        if (info.kind === 'root') {
          const rank = draft.roots.length - info.wireIndex;
          announce(
            `Grabbed ${rootName(draft.roots[info.wireIndex])}, priority ${rank} of ${draft.roots.length}. Use Arrow Up and Arrow Down to reorder, Enter or Space to drop, Escape to cancel.`,
          );
        } else {
          const grp = draft.roots[info.groupWireIndex].item;
          if (grp.kind === 'group') {
            const leaf = grp.items[info.childWireIndex];
            announce(
              `Grabbed ${title(leaf.quality_id)} in ${grp.name}. Use Arrow Up and Arrow Down to reorder, Arrow Left to ungroup, Enter or Space to drop, Escape to cancel.`,
            );
          }
        }
      }
      return;
    }

    if (grabbed?.id !== id) return;

    if (event.key === 'Escape') {
      event.preventDefault();
      draft.roots = grabbed.snapshot;
      draft.cutoff = grabbed.cutoff;
      grabbed = null;
      announce('Reorder cancelled.');
      void focusHandle(id);
      return;
    }

    if (info.kind === 'root') {
      if (event.key === 'ArrowUp' && info.wireIndex < draft.roots.length - 1) {
        event.preventDefault();
        moveRootVisual(info.wireIndex, -1);
        void focusHandle(id);
      } else if (event.key === 'ArrowDown' && info.wireIndex > 0) {
        event.preventDefault();
        moveRootVisual(info.wireIndex, 1);
        void focusHandle(id);
      } else if (event.key === 'ArrowRight') {
        const current = draft.roots[info.wireIndex];
        if (current?.item.kind === 'quality') {
          // Look for an adjacent group visually above (wireIndex + 1) or below (wireIndex - 1).
          const targetGroup = [draft.roots[info.wireIndex + 1], draft.roots[info.wireIndex - 1]].find(
            (candidate) => candidate?.item.kind === 'group',
          );
          if (targetGroup && targetGroup.item.kind === 'group') {
            event.preventDefault();
            const qId = current.item.quality_id;
            const gName = targetGroup.item.name;
            moveLeaf(draft, info.wireIndex, null, targetGroup.key);
            grabbed = null;
            ondirty();
            announce(`Moved ${title(qId)} into group ${gName}.`);
            void focusHandle(`leaf-${targetGroup.key}-${qId}`);
          }
        }
      }
    } else {
      const grpRoot = draft.roots[info.groupWireIndex];
      if (!grpRoot || grpRoot.item.kind !== 'group') return;
      if (event.key === 'ArrowUp' && info.childWireIndex < grpRoot.item.items.length - 1) {
        event.preventDefault();
        moveLeafVisual(info.groupWireIndex, info.childWireIndex, -1);
        void focusHandle(id);
      } else if (event.key === 'ArrowDown' && info.childWireIndex > 0) {
        event.preventDefault();
        moveLeafVisual(info.groupWireIndex, info.childWireIndex, 1);
        void focusHandle(id);
      } else if (event.key === 'ArrowLeft') {
        event.preventDefault();
        const leaf = grpRoot.item.items[info.childWireIndex];
        moveLeafToRootAt(draft, info.groupWireIndex, info.childWireIndex, info.groupWireIndex + 1);
        grabbed = null;
        ondirty();
        announce(`Moved ${title(leaf.quality_id)} out of ${grpRoot.item.name} to top level.`);
      }
    }
  }

  function handleRootDrop(targetWireIndex: number) {
    if (disabled || !dragging) return;
    if (dragging.kind === 'root') {
      if (dragging.wireIndex !== targetWireIndex) {
        const name = rootName(draft.roots[dragging.wireIndex]);
        draft.roots = moveItem(draft.roots, dragging.wireIndex, targetWireIndex);
        ondirty();
        announce(`${name} moved to priority ${draft.roots.length - targetWireIndex} of ${draft.roots.length}.`);
      }
    } else {
      const grp = draft.roots[dragging.groupWireIndex];
      const leaf = grp?.item.kind === 'group' ? grp.item.items[dragging.childWireIndex] : null;
      if (leaf) {
        moveLeafToRootAt(draft, dragging.groupWireIndex, dragging.childWireIndex, targetWireIndex);
        ondirty();
        announce(`${title(leaf.quality_id)} moved to top level.`);
      }
    }
    dragging = null;
    dropTarget = null;
  }

  function handleGroupDrop(targetGroupKey: string) {
    if (disabled || !dragging) return;
    const targetGroup = draft.roots.find((r) => r.key === targetGroupKey);
    if (!targetGroup || targetGroup.item.kind !== 'group') return;
    if (dragging.kind === 'root') {
      const src = draft.roots[dragging.wireIndex];
      if (src?.item.kind === 'quality') {
        const qName = title(src.item.quality_id);
        moveLeaf(draft, dragging.wireIndex, null, targetGroupKey);
        ondirty();
        announce(`${qName} grouped into ${targetGroup.item.name}.`);
      } else {
        const targetWireIndex = draft.roots.findIndex((r) => r.key === targetGroupKey);
        handleRootDrop(targetWireIndex);
        return;
      }
    } else {
      const srcGroup = draft.roots[dragging.groupWireIndex];
      if (srcGroup && srcGroup.key !== targetGroupKey && srcGroup.item.kind === 'group') {
        const leaf = srcGroup.item.items[dragging.childWireIndex];
        moveLeaf(draft, dragging.groupWireIndex, dragging.childWireIndex, targetGroupKey);
        ondirty();
        if (leaf) announce(`${title(leaf.quality_id)} moved to ${targetGroup.item.name}.`);
      }
    }
    dragging = null;
    dropTarget = null;
  }

  function handleLeafDrop(groupWireIndex: number, targetChildWireIndex: number) {
    if (disabled || !dragging) return;
    const targetGroup = draft.roots[groupWireIndex];
    if (!targetGroup || targetGroup.item.kind !== 'group') return;
    if (dragging.kind === 'leaf' && dragging.groupWireIndex === groupWireIndex) {
      if (dragging.childWireIndex !== targetChildWireIndex) {
        const leaf = targetGroup.item.items[dragging.childWireIndex];
        targetGroup.item.items = moveItem(
          targetGroup.item.items,
          dragging.childWireIndex,
          targetChildWireIndex,
        );
        ondirty();
        announce(`${title(leaf.quality_id)} reordered inside ${targetGroup.item.name}.`);
      }
    } else {
      handleGroupDrop(targetGroup.key);
      return;
    }
    dragging = null;
    dropTarget = null;
  }
</script>

<p class="priority-note">
  {tr('Highest priority first: top entries are preferred over lower entries. Drag handles, press Space and Arrow keys on a handle, or use the Move buttons to reorder and group qualities.')}
</p>
<p class="sr-only" role="status" aria-live="polite">{announcement}</p>

<ol class="priority-list" aria-label={tr('Quality priority order (highest first)')}>
  {#each displayRoots as { root, wireIndex }, displayIndex (root.key)}
    {@const name = rootName(root)}
    {@const handleId = `root-${root.key}`}
    {@const isGroup = root.item.kind === 'group'}
    <li
      class="quality-row"
      class:group-row={isGroup}
      class:drop-over={dropTarget === handleId}
      class:is-grabbed={grabbed?.id === handleId}
      data-priority-rank={displayIndex + 1}
      ondragover={(event) => {
        if (!disabled && dragging) {
          event.preventDefault();
          dropTarget = handleId;
        }
      }}
      ondragleave={() => {
        if (dropTarget === handleId) dropTarget = null;
      }}
      ondrop={(event) => {
        event.preventDefault();
        handleRootDrop(wireIndex);
      }}
    >
      <div class="row-header">
        <button
          type="button"
          class="drag-handle"
          data-drag-id={handleId}
          draggable={!disabled}
          {disabled}
          aria-pressed={grabbed?.id === handleId}
          aria-label={tr('Drag or press Space to reorder {0}', { 0: name })}
          ondragstart={(event) => {
            dragging = { kind: 'root', wireIndex };
            event.dataTransfer?.setData('text/plain', root.key);
            if (event.dataTransfer) event.dataTransfer.effectAllowed = 'move';
          }}
          ondragend={() => {
            dragging = null;
            dropTarget = null;
          }}
          onkeydown={(event) => onHandleKeydown(event, handleId, { kind: 'root', wireIndex })}
        >
          <span aria-hidden="true">::</span>
        </button>
        <span class="rank-badge" aria-label={tr('Priority {0}', { 0: displayIndex + 1 })}>#{displayIndex + 1}</span>
        <label class="allow-label">
          <input
            type="checkbox"
            checked={root.item.allowed}
            onchange={(event) => {
              setAllowed(root, event.currentTarget.checked);
              ondirty();
            }}
          />
          {tr('Allow')} {name}
        </label>
        <div class="row-controls">
          <button
            type="button"
            disabled={disabled || displayIndex === 0}
            aria-label={tr('Move {0} up', { 0: name })}
            onclick={() => moveRootVisual(wireIndex, -1)}
          >
            ↑
          </button>
          <button
            type="button"
            disabled={disabled || displayIndex === displayRoots.length - 1}
            aria-label={tr('Move {0} down', { 0: name })}
            onclick={() => moveRootVisual(wireIndex, 1)}
          >
            ↓
          </button>
        </div>
      </div>

      {#if root.item.kind === 'group'}
        {@const groupItem = root.item}
        <div
          class="group-body"
          class:group-drop-over={dropTarget === `group-${root.key}`}
          role="group"
          aria-label={tr('Group {0}', { 0: groupItem.name })}
          ondragover={(event) => {
            if (!disabled && dragging) {
              event.preventDefault();
              event.stopPropagation();
              dropTarget = `group-${root.key}`;
            }
          }}
          ondragleave={() => {
            if (dropTarget === `group-${root.key}`) dropTarget = null;
          }}
          ondrop={(event) => {
            event.preventDefault();
            event.stopPropagation();
            handleGroupDrop(root.key);
          }}
        >
          <div class="group-meta">
            <label>{tr('Group name')} <input bind:value={groupItem.name} /></label>
            <button
              type="button"
              onclick={() => {
                dissolve(draft, wireIndex);
                ondirty();
              }}
            >
              {tr('Dissolve')} {groupItem.name}
            </button>
          </div>
          {#if !groupItem.items.length}
            <p class="group-empty">{tr('Drop a quality here or use "Move to" below to add qualities to this group.')}</p>
          {/if}
          <ol class="group-list">
            {#each displayLeaves(groupItem.items) as { leaf, wireIndex: childWireIndex }, childDisplayIndex (leaf.quality_id)}
              {@const leafName = title(leaf.quality_id)}
              {@const leafHandleId = `leaf-${root.key}-${leaf.quality_id}`}
              <li
                class="group-leaf"
                class:drop-over={dropTarget === leafHandleId}
                class:is-grabbed={grabbed?.id === leafHandleId}
                ondragover={(event) => {
                  if (!disabled && dragging) {
                    event.preventDefault();
                    event.stopPropagation();
                    dropTarget = leafHandleId;
                  }
                }}
                ondragleave={() => {
                  if (dropTarget === leafHandleId) dropTarget = null;
                }}
                ondrop={(event) => {
                  event.preventDefault();
                  event.stopPropagation();
                  handleLeafDrop(wireIndex, childWireIndex);
                }}
              >
                <div class="row-header">
                  <button
                    type="button"
                    class="drag-handle"
                    data-drag-id={leafHandleId}
                    draggable={!disabled}
                    {disabled}
                    aria-pressed={grabbed?.id === leafHandleId}
                    aria-label={tr('Drag or press Space to reorder {0} in group', { 0: leafName })}
                    ondragstart={(event) => {
                      event.stopPropagation();
                      dragging = { kind: 'leaf', groupWireIndex: wireIndex, childWireIndex };
                      event.dataTransfer?.setData('text/plain', String(leaf.quality_id));
                      if (event.dataTransfer) event.dataTransfer.effectAllowed = 'move';
                    }}
                    ondragend={() => {
                      dragging = null;
                      dropTarget = null;
                    }}
                    onkeydown={(event) =>
                      onHandleKeydown(event, leafHandleId, {
                        kind: 'leaf',
                        groupWireIndex: wireIndex,
                        childWireIndex,
                      })}
                  >
                    <span aria-hidden="true">::</span>
                  </button>
                  <label class="allow-label">
                    <input
                      type="checkbox"
                      checked={leaf.allowed}
                      onchange={(event) => {
                        leaf.allowed = event.currentTarget.checked;
                        childAllowed(wireIndex);
                      }}
                    />
                    {tr('Allow')} {leafName}
                  </label>
                  <div class="row-controls">
                    <button
                      type="button"
                      disabled={disabled || childDisplayIndex === 0}
                      aria-label={tr('Move {0} up in group', { 0: leafName })}
                      onclick={() => moveLeafVisual(wireIndex, childWireIndex, -1)}
                    >
                      ↑
                    </button>
                    <button
                      type="button"
                      disabled={disabled || childDisplayIndex === groupItem.items.length - 1}
                      aria-label={tr('Move {0} down in group', { 0: leafName })}
                      onclick={() => moveLeafVisual(wireIndex, childWireIndex, 1)}
                    >
                      ↓
                    </button>
                  </div>
                </div>
                {@render sizes(leaf)}
                {@render moveSelect(wireIndex, childWireIndex, leaf.quality_id)}
              </li>
            {/each}
          </ol>
        </div>
      {:else}
        {@render sizes(root.item)}
        {@render moveSelect(wireIndex, null, root.item.quality_id)}
      {/if}
    </li>
  {/each}
</ol>

{#snippet sizes(leaf: QualityProfileLeafInput)}
  {@const globalDef = catalog.find((d) => d.quality.id === leaf.quality_id)}
  {@const hasOverride = leaf.min_size != null || leaf.preferred_size != null || leaf.max_size != null}
  <fieldset class="sizes">
    <legend>
      {title(leaf.quality_id)} {tr('size limits (MB/min, 0–')}{domain === 'tv' ? 1000 : 2000}{tr('; blank uses global limits)')}
    </legend>
    {#if globalDef}
      <small class="global-sizes">
        {tr('Global defaults: min')} {globalDef.min_size ?? 'unset'} {tr('· preferred')} {globalDef.preferred_size ?? 'unset'} {tr('· max')} {globalDef.max_size ?? 'unset'} MB/min
      </small>
    {/if}
    <label>
      {tr('Minimum')}
      <input
        aria-label={tr('{0} minimum size', { 0: title(leaf.quality_id) })}
        type="number"
        min="0"
        max={domain === 'tv' ? 1000 : 2000}
        step="any"
        placeholder={globalDef?.min_size != null ? String(globalDef.min_size) : ''}
        value={leaf.min_size ?? ''}
        oninput={(e) => {
          leaf.min_size = e.currentTarget.value === '' ? null : Number(e.currentTarget.value);
          ondirty();
        }}
      />
    </label>
    <label>
      {tr('Preferred')}
      <input
        aria-label={tr('{0} preferred size', { 0: title(leaf.quality_id) })}
        type="number"
        min="0"
        max={domain === 'tv' ? 1000 : 2000}
        step="any"
        placeholder={globalDef?.preferred_size != null ? String(globalDef.preferred_size) : ''}
        value={leaf.preferred_size ?? ''}
        oninput={(e) => {
          leaf.preferred_size = e.currentTarget.value === '' ? null : Number(e.currentTarget.value);
          ondirty();
        }}
      />
    </label>
    <label>
      {tr('Maximum')}
      <input
        aria-label={tr('{0} maximum size', { 0: title(leaf.quality_id) })}
        type="number"
        min="0"
        max={domain === 'tv' ? 1000 : 2000}
        step="any"
        placeholder={globalDef?.max_size != null ? String(globalDef.max_size) : ''}
        value={leaf.max_size ?? ''}
        oninput={(e) => {
          leaf.max_size = e.currentTarget.value === '' ? null : Number(e.currentTarget.value);
          ondirty();
        }}
      />
    </label>
    {#if hasOverride}
      <button
        type="button"
        onclick={() => {
          leaf.min_size = null;
          leaf.preferred_size = null;
          leaf.max_size = null;
          ondirty();
        }}
      >
        {tr('Reset')} {title(leaf.quality_id)} {tr('sizes to global')}
      </button>
    {/if}
  </fieldset>
{/snippet}

{#snippet moveSelect(wireIndex: number, childWireIndex: number | null, qualityId: number)}
  <label class="move-select">
    {tr('Move')} {title(qualityId)} to
    <select
      aria-label={tr('Move {0} to', { 0: title(qualityId) })}
      value=""
      onchange={(event) => {
        if (event.currentTarget.value) {
          moveLeaf(draft, wireIndex, childWireIndex, event.currentTarget.value);
          ondirty();
          event.currentTarget.value = '';
        }
      }}
    >
      <option value="">{tr('Choose destination')}</option>
      {#if childWireIndex !== null}
        <option value="root">{tr('Top level (highest priority)')}</option>
      {/if}
      {#each displayRoots as { root: target, wireIndex: targetIndex } (target.key)}
        {#if target.item.kind === 'group' && targetIndex !== wireIndex}
          <option value={target.key}>{target.item.name}</option>
        {/if}
      {/each}
    </select>
  </label>
{/snippet}

<style>
  .priority-note {
    font-size: 0.9rem;
    color: var(--muted, #42586a);
    margin: 0.5rem 0;
  }
  .priority-list,
  .group-list {
    list-style: none;
    padding: 0;
    margin: 0.5rem 0;
    display: grid;
    gap: 0.55rem;
  }
  .quality-row {
    padding: 0.7rem;
    border: 1px solid var(--line, #cbd5de);
    border-radius: 5px;
  }
  .group-row {
    border-left: 4px solid var(--link, #245ba8);
  }
  .drop-over,
  .group-drop-over {
    outline: 2px dashed var(--link, #245ba8);
    outline-offset: 2px;
  }
  .is-grabbed {
    outline: 2px solid var(--link, #245ba8);
  }
  .row-header {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.45rem;
  }
  .drag-handle {
    cursor: grab;
    font-weight: 700;
    letter-spacing: -0.08em;
    padding: 0.25rem 0.45rem;
    min-width: 2rem;
  }
  .drag-handle:active {
    cursor: grabbing;
  }
  .rank-badge {
    font-size: 0.85rem;
    font-variant-numeric: tabular-nums;
    font-weight: 700;
    color: var(--muted, #42586a);
  }
  .allow-label {
    display: inline-flex;
    align-items: center;
    gap: 0.4rem;
    margin: 0;
    margin-right: auto;
  }
  .row-controls {
    display: inline-flex;
    gap: 0.25rem;
  }
  .group-body {
    margin-top: 0.65rem;
    padding: 0.6rem;
    border: 1px dashed var(--line, #cbd5de);
    border-radius: 4px;
  }
  .group-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: end;
    gap: 0.6rem;
    margin-bottom: 0.5rem;
  }
  .group-empty {
    font-size: 0.88rem;
    color: var(--muted, #42586a);
    margin: 0.35rem 0;
  }
  .group-leaf {
    padding: 0.55rem;
    border: 1px solid var(--line, #cbd5de);
    border-radius: 4px;
  }
  .sizes {
    display: flex;
    flex-wrap: wrap;
    gap: 0.6rem;
    border: 1px solid var(--line, #cbd5de);
    padding: 0.65rem;
    margin: 0.55rem 0;
  }
  .sizes label {
    display: inline-grid;
    min-width: 7rem;
    flex: 1 1 7rem;
  }
  .global-sizes {
    flex-basis: 100%;
    color: var(--muted, #42586a);
  }
  .move-select {
    display: inline-flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.4rem;
    margin: 0.25rem 0 0;
  }
  .move-select select {
    width: auto;
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
</style>
