<script lang="ts">
	// Pick a colour from named gels, or any colour; optionally "Rainbow" (null). Used by every effect that
	// takes a colour.
	import { GELS, fromHex, toHex } from '#lib/effects.ts';
	import type { Rgb } from '#lib/types.ts';

	interface Props {
		label: string;
		value: Rgb | null;
		/** Offer a "Rainbow" choice that sets null. */
		rainbow?: boolean;
		onchange: (c: Rgb | null) => void;
	}
	let { label, value, rainbow = false, onchange }: Props = $props();
	const id = $props.id();
	const COLS = 2;
	const cur = $derived(value ? toHex(value) : null);

	type GelOption = { key: string; name: string; hex: string | null; value: Rgb | null };
	const options = $derived<GelOption[]>([
		...(rainbow ? [{ key: 'rainbow', name: 'Rainbow', hex: null, value: null }] : []),
		...GELS.map((g) => ({ key: g.hex, name: g.name, hex: g.hex, value: fromHex(g.hex) }))
	]);
	const isSelected = (o: GelOption) => (o.hex === null ? value === null : cur === o.hex);
	const selectedIndex = $derived(options.findIndex(isSelected));
	const tabStop = $derived(selectedIndex >= 0 ? selectedIndex : 0);

	let buttons: (HTMLButtonElement | undefined)[] = [];

	function onkeydown(e: KeyboardEvent, i: number) {
		const n = options.length;
		if (!n) return;
		let next = -1;
		switch (e.key) {
			case 'ArrowRight':
				next = (i + 1) % n;
				break;
			case 'ArrowLeft':
				next = (i - 1 + n) % n;
				break;
			case 'ArrowDown':
				next = i + COLS < n ? i + COLS : i % COLS;
				break;
			case 'ArrowUp':
				if (i - COLS >= 0) {
					next = i - COLS;
				} else {
					let j = i % COLS;
					while (j + COLS < n) j += COLS;
					next = j;
				}
				break;
			case 'Home':
				next = 0;
				break;
			case 'End':
				next = n - 1;
				break;
			default:
				return;
		}
		e.preventDefault();
		onchange(options[next].value);
		buttons[next]?.focus();
	}
</script>

<div class="picker" role="radiogroup" aria-label={label}>
	<p class="label">{label}</p>
	<div class="gels">
		{#each options as o, i (o.key)}
			<button
				bind:this={buttons[i]}
				type="button"
				class="gel-chip"
				role="radio"
				aria-checked={isSelected(o)}
				tabindex={i === tabStop ? 0 : -1}
				onclick={() => onchange(o.value)}
				onkeydown={(e) => onkeydown(e, i)}
			>
				<span class="chip" class:rainbow={o.hex === null} style:background={o.hex ?? undefined}></span>{o.name}
			</button>
		{/each}
	</div>
	<div class="custom">
		<label class="label" for={id}>Or any colour</label>
		<input {id} type="color" value={cur ?? '#e0a33e'} oninput={(e) => onchange(fromHex(e.currentTarget.value))} />
		<output class="num" for={id}>{cur ? cur.toUpperCase() : 'Rainbow'}</output>
	</div>
</div>

<style>
	.picker {
		display: grid;
		gap: 8px;
	}
	.picker > .label {
		margin: 0;
	}
	.gels {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 2px 4px;
	}
	.gel-chip {
		display: flex;
		align-items: center;
		gap: 8px;
		height: 30px;
		padding: 0 8px 0 4px;
		border: 1px solid transparent;
		border-radius: var(--radius);
		background: none;
		color: var(--color-ink-2);
		font-size: 12px;
		text-align: left;
		transition:
			background-color var(--t-fast) var(--ease),
			border-color var(--t-fast) var(--ease),
			color var(--t-fast) var(--ease);
	}
	.gel-chip:hover {
		background: var(--color-surface-2);
		border-color: var(--color-seam-2);
		color: var(--color-ink);
	}
	.gel-chip:active {
		background: var(--color-surface-3);
		border-color: var(--color-ink-3);
	}
	.gel-chip[aria-checked='true'] {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
		color: var(--color-ink);
		font-weight: 600;
	}
	.gel-chip:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
	}
	.chip {
		width: 14px;
		height: 20px;
		border-radius: 3px;
		box-shadow: inset 0 0 0 1px rgb(0 0 0 / 0.12);
		flex: none;
	}
	.chip.rainbow {
		background: linear-gradient(180deg, #ff0060, #ff8a00, #ffe600, #2bd94a, #00b3ff, #b040ff);
	}
	.custom {
		display: flex;
		align-items: center;
		gap: 10px;
	}
	.custom label {
		margin-right: auto;
	}
	.custom output {
		color: var(--color-ink-3);
		font-size: 12px;
	}
	input[type='color'] {
		appearance: none;
		width: 44px;
		height: 28px;
		padding: 0;
		border: var(--hair-strong);
		border-radius: var(--radius-sm);
		background: none;
		overflow: hidden;
		transition: border-color var(--t-fast) var(--ease);
	}
	input[type='color']:hover {
		border-color: var(--color-ink-3);
	}
	input[type='color']:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
		border-color: var(--color-select);
	}
	input[type='color']::-webkit-color-swatch-wrapper {
		padding: 2px;
	}
	input[type='color']::-webkit-color-swatch {
		border: 0;
		border-radius: 3px;
	}
</style>
