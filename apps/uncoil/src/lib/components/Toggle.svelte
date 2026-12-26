<script lang="ts">
	// On/off switch: label on the left, a pill switch on the right that fills with ink when on.
	interface Props {
		label: string;
		checked: boolean;
		hint?: string;
		disabled?: boolean;
	}
	let { label, checked = $bindable(), hint, disabled = false }: Props = $props();
	const id = $props.id();
</script>

<div class="toggle" class:disabled>
	<button
		{id}
		type="button"
		role="switch"
		aria-checked={checked}
		aria-describedby={hint ? `${id}-hint` : undefined}
		{disabled}
		onclick={(e) => {
			// A click on the inner spans still reaches Svelte's delegated handler when the button is disabled
			// (by a disabled fieldset, say), so check before flipping.
			if (!disabled && !e.currentTarget.matches(':disabled')) checked = !checked;
		}}
	>
		<span class="text">{label}</span>
		<span class="track" class:on={checked} aria-hidden="true"><span class="knob"></span></span>
	</button>
	{#if hint}
		<p class="hint" id="{id}-hint">{hint}</p>
	{/if}
</div>

<style>
	.toggle {
		display: grid;
		gap: 6px;
		transition: opacity var(--t-mid) var(--ease);
	}
	.toggle.disabled {
		opacity: 0.45;
	}
	button {
		display: grid;
		grid-template-columns: 1fr auto;
		align-items: center;
		gap: 16px;
		width: 100%;
		padding: 2px 0;
		background: none;
		border: 0;
		border-radius: var(--radius);
		text-align: left;
	}
	button:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
	}
	.text {
		font-size: 12px;
		font-weight: 500;
		line-height: 1.4;
		color: var(--color-ink);
	}
	.track {
		position: relative;
		width: 38px;
		height: 22px;
		border-radius: 11px;
		border: 1px solid var(--color-seam);
		background: var(--color-surface-3);
		transition:
			background-color var(--t-mid) var(--ease),
			border-color var(--t-mid) var(--ease);
	}
	.knob {
		position: absolute;
		top: 2px;
		left: 2px;
		width: 16px;
		height: 16px;
		border-radius: 50%;
		background: var(--color-ink-2);
		box-shadow: 0 1px 2px rgb(0 0 0 / 0.3);
		transition:
			transform var(--t-slow) var(--ease),
			background-color var(--t-mid) var(--ease);
	}
	.on {
		background: var(--color-ink);
		border-color: var(--color-ink);
	}
	.on .knob {
		transform: translateX(16px);
		background: var(--color-ground);
	}
	button:hover:not(:disabled) .track:not(.on) {
		background: var(--color-seam-2);
		border-color: var(--color-ink-4);
	}
	button:hover:not(:disabled) .track.on {
		opacity: 0.9;
	}
	button:active:not(:disabled) .track:not(.on) {
		border-color: var(--color-ink-3);
	}
	button:active:not(:disabled) .knob {
		transform: scale(0.94);
	}
	button:active:not(:disabled) .track.on .knob {
		transform: translateX(16px) scale(0.94);
	}
	.hint {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.45;
		max-width: 52ch;
	}
</style>
