<script lang="ts">
  import { useTranslation } from '../../lib/i18n';

  const tr = useTranslation();

  let {
    qualityName,
    minLimit,
    maxLimit,
    unit,
    minValue = $bindable(''),
    preferredValue = $bindable(''),
    maxValue = $bindable(''),
    disabled = false,
    onchange = () => {},
  }: {
    qualityName: string;
    minLimit: number;
    maxLimit: number;
    unit: string;
    minValue: string;
    preferredValue: string;
    maxValue: string;
    disabled?: boolean;
    onchange?: () => void;
  } = $props();

  function parseNumber(raw: string): number | null {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    const n = Number(trimmed);
    return Number.isFinite(n) ? n : null;
  }

  function clamp(value: number): number {
    return Math.max(minLimit, Math.min(maxLimit, value));
  }

  const parsedMin = $derived(parseNumber(minValue));
  const parsedPref = $derived(parseNumber(preferredValue));
  const parsedMax = $derived(parseNumber(maxValue));

  const sliderMin = $derived(clamp(parsedMin ?? minLimit));
  const sliderMax = $derived(clamp(parsedMax ?? maxLimit));
  const sliderPref = $derived(
    clamp(parsedPref ?? Math.round((sliderMin + sliderMax) / 2)),
  );

  const span = $derived(Math.max(1, maxLimit - minLimit));
  const minPct = $derived(((sliderMin - minLimit) / span) * 100);
  const prefPct = $derived(((sliderPref - minLimit) / span) * 100);
  const maxPct = $derived(((sliderMax - minLimit) / span) * 100);

  function formatMb(mbPerMin: number | null, minutes: number, fallback: string): string {
    if (mbPerMin === null) return fallback;
    if (mbPerMin < 0) return fallback;
    const total = mbPerMin * minutes;
    const rounded = total >= 100 ? Math.round(total) : Math.round(total * 10) / 10;
    const mbText = `${rounded.toLocaleString('en-US')} MB`;
    if (rounded >= 1024) {
      const gb = (rounded / 1024).toFixed(1);
      return `${mbText} (${gb} GB)`;
    }
    return mbText;
  }

  function onMinSlide(raw: string) {
    const next = clamp(Number(raw));
    minValue = String(next);
    if (parsedPref !== null && parsedPref < next) preferredValue = String(next);
    if (parsedMax !== null && parsedMax < next) maxValue = String(next);
    onchange();
  }

  function onPrefSlide(raw: string) {
    let next = clamp(Number(raw));
    if (parsedMin !== null && next < parsedMin) next = parsedMin;
    if (parsedMax !== null && next > parsedMax) next = parsedMax;
    preferredValue = String(next);
    onchange();
  }

  function onMaxSlide(raw: string) {
    const next = clamp(Number(raw));
    maxValue = next >= maxLimit ? '' : String(next);
    if (parsedMin !== null && parsedMin > next) minValue = String(next);
    if (parsedPref !== null && parsedPref > next) preferredValue = String(next);
    onchange();
  }
</script>

<div class="size-slider" aria-label={tr('{0} size range', { 0: qualityName })}>
  <div class="track-wrap">
    <div class="track-rail" aria-hidden="true">
      <div class="track-fill" style={`left:${minPct}%;width:${Math.max(0, maxPct - minPct)}%`}></div>
      {#if parsedPref !== null}
        <div class="track-pref-mark" style={`left:${prefPct}%`}></div>
      {/if}
    </div>
    <input
      class="thumb thumb-min"
      type="range"
      min={minLimit}
      max={maxLimit}
      step="1"
      value={sliderMin}
      {disabled}
      aria-label={tr('{0} minimum size slider', { 0: qualityName })}
      aria-valuetext={`${sliderMin} ${unit}`}
      oninput={(e) => onMinSlide(e.currentTarget.value)}
    />
    <input
      class="thumb thumb-pref"
      type="range"
      min={minLimit}
      max={maxLimit}
      step="1"
      value={sliderPref}
      {disabled}
      aria-label={tr('{0} preferred size slider', { 0: qualityName })}
      aria-valuetext={parsedPref === null ? tr('Unset') : `${sliderPref} ${unit}`}
      oninput={(e) => onPrefSlide(e.currentTarget.value)}
    />
    <input
      class="thumb thumb-max"
      type="range"
      min={minLimit}
      max={maxLimit}
      step="1"
      value={sliderMax}
      {disabled}
      aria-label={tr('{0} maximum size slider', { 0: qualityName })}
      aria-valuetext={parsedMax === null ? tr('Unlimited') : `${sliderMax} ${unit}`}
      oninput={(e) => onMaxSlide(e.currentTarget.value)}
    />
  </div>
  <div class="previews">
    <div class="preview-row" data-preview="30m">
      <strong>{tr('30 min')}:</strong>
      <span>{tr('Min')} {formatMb(parsedMin, 30, '0 MB')}</span>
      <span>{tr('Pref')} {formatMb(parsedPref, 30, tr('Unset'))}</span>
      <span>{tr('Max')} {formatMb(parsedMax, 30, tr('Unlimited'))}</span>
    </div>
    <div class="preview-row" data-preview="60m">
      <strong>{tr('60 min')}:</strong>
      <span>{tr('Min')} {formatMb(parsedMin, 60, '0 MB')}</span>
      <span>{tr('Pref')} {formatMb(parsedPref, 60, tr('Unset'))}</span>
      <span>{tr('Max')} {formatMb(parsedMax, 60, tr('Unlimited'))}</span>
    </div>
  </div>
</div>

<style>
  .size-slider {
    grid-column: 1 / -1;
    display: grid;
    gap: 0.45rem;
    padding: 0.35rem 0 0.2rem;
  }
  .track-wrap {
    position: relative;
    height: 1.9rem;
    display: flex;
    align-items: center;
  }
  .track-rail {
    position: relative;
    width: 100%;
    height: 0.45rem;
    border-radius: 999px;
    background: var(--line, #cbd5de);
  }
  .track-fill {
    position: absolute;
    top: 0;
    bottom: 0;
    border-radius: 999px;
    background: var(--link, #245ba8);
  }
  .track-pref-mark {
    position: absolute;
    top: -0.25rem;
    width: 0.22rem;
    height: 0.95rem;
    border-radius: 2px;
    transform: translateX(-50%);
    background: var(--ink, #173f79);
  }
  .thumb {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    margin: 0;
    padding: 0;
    border: 0;
    background: transparent;
    pointer-events: none;
    appearance: none;
    -webkit-appearance: none;
  }
  .thumb::-webkit-slider-runnable-track {
    background: transparent;
    border: 0;
  }
  .thumb::-moz-range-track {
    background: transparent;
    border: 0;
  }
  .thumb::-webkit-slider-thumb {
    pointer-events: auto;
    appearance: none;
    -webkit-appearance: none;
    width: 1.25rem;
    height: 1.25rem;
    border-radius: 50%;
    border: 2px solid var(--panel, #ffffff);
    background: var(--link, #245ba8);
    cursor: ew-resize;
    box-shadow: 0 0 0 1px var(--ink, #243746);
  }
  .thumb-pref::-webkit-slider-thumb {
    width: 1.05rem;
    height: 1.05rem;
    border-radius: 3px;
    background: var(--ink, #243746);
  }
  .thumb::-moz-range-thumb {
    pointer-events: auto;
    width: 1.25rem;
    height: 1.25rem;
    border-radius: 50%;
    border: 2px solid var(--panel, #ffffff);
    background: var(--link, #245ba8);
    cursor: ew-resize;
    box-shadow: 0 0 0 1px var(--ink, #243746);
  }
  .thumb-pref::-moz-range-thumb {
    width: 1.05rem;
    height: 1.05rem;
    border-radius: 3px;
    background: var(--ink, #243746);
  }
  .thumb:disabled::-webkit-slider-thumb,
  .thumb:disabled::-moz-range-thumb {
    opacity: 0.5;
    cursor: default;
  }
  .previews {
    display: flex;
    flex-wrap: wrap;
    gap: 0.35rem 1.25rem;
    font-size: 0.85rem;
    font-variant-numeric: tabular-nums;
    color: var(--muted, #42586a);
  }
  .preview-row {
    display: flex;
    flex-wrap: wrap;
    gap: 0.2rem 0.65rem;
    align-items: baseline;
  }
  .preview-row strong {
    color: var(--ink, #243746);
  }
</style>
