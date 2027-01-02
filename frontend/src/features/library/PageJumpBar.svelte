<script lang="ts">
  import { useTranslation } from '../../lib/i18n';
  import { JUMP_LETTERS, type JumpLetter } from '../../lib/library-index-state';

  const tr = useTranslation();

  let {
    offsets,
    activeLetter = null,
    disabled = false,
    onjump,
  }: {
    offsets: Partial<Record<JumpLetter, number>>;
    activeLetter?: JumpLetter | null;
    disabled?: boolean;
    onjump: (letter: JumpLetter, offset: number) => void;
  } = $props();

  let buttons: (HTMLButtonElement | undefined)[] = $state([]);

  function moveFocus(currentIndex: number, step: number) {
    const enabled = JUMP_LETTERS.map((letter, idx) => ({ letter, idx })).filter(
      ({ letter }) => offsets[letter] !== undefined,
    );
    if (!enabled.length) return;
    const pos = enabled.findIndex(entry => entry.idx === currentIndex);
    if (pos === -1) return;
    const next = enabled[(pos + step + enabled.length) % enabled.length];
    buttons[next.idx]?.focus();
  }

  function handleKeydown(event: KeyboardEvent, index: number) {
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
      event.preventDefault();
      moveFocus(index, 1);
    } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
      event.preventDefault();
      moveFocus(index, -1);
    } else if (event.key === 'Home') {
      event.preventDefault();
      const first = JUMP_LETTERS.findIndex(letter => offsets[letter] !== undefined);
      if (first >= 0) buttons[first]?.focus();
    } else if (event.key === 'End') {
      event.preventDefault();
      for (let i = JUMP_LETTERS.length - 1; i >= 0; i--) {
        if (offsets[JUMP_LETTERS[i]] !== undefined) {
          buttons[i]?.focus();
          break;
        }
      }
    }
  }
</script>

<nav class="jump-bar" aria-label={tr('Jump to letter')}>
  {#each JUMP_LETTERS as letter, index (letter)}
    {@const targetOffset = offsets[letter]}
    {@const available = targetOffset !== undefined}
    <button
      bind:this={buttons[index]}
      type="button"
      class="jump-btn"
      disabled={disabled || !available}
      aria-current={activeLetter === letter ? 'true' : undefined}
      aria-label={letter === '#' ? tr('Jump to numbers and symbols') : tr('Jump to {0}', { 0: letter })}
      onkeydown={event => handleKeydown(event, index)}
      onclick={() => {
        if (available && targetOffset !== undefined) onjump(letter, targetOffset);
      }}
    >
      {letter}
    </button>
  {/each}
</nav>

<style>
  .jump-bar {
    display: flex;
    flex-wrap: wrap;
    gap: 0.25rem;
    margin-block: 0.65rem;
    padding: 0.35rem;
    border: 1px solid #cbd5de;
    border-radius: 5px;
    background: #f8fafc;
  }
  .jump-btn {
    min-width: 1.75rem;
    min-height: 1.75rem;
    padding: 0.15rem 0.35rem;
    font-size: 0.82rem;
    font-weight: 600;
    line-height: 1.2;
    text-align: center;
  }
  .jump-btn[aria-current='true'] {
    background: #245ba8;
    border-color: #245ba8;
    color: #fff;
  }
  :global(html[data-theme='dark']) .jump-bar {
    background: #13202c;
    border-color: #495d6f;
  }
  :global(html[data-theme='dark']) .jump-btn[aria-current='true'] {
    background: #285782;
    border-color: #86c9ff;
    color: #fff;
  }
</style>
