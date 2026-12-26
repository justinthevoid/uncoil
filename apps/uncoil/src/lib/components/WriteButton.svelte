<script lang="ts">
	// Writing a device's onboard memory takes two deliberate clicks: the action, then Confirm in a panel
	// that says what will change and how to undo it. Escape or Cancel backs out.
	import { tick } from 'svelte';
	import { fade } from 'svelte/transition';
	import { ms } from '#lib/motion.ts';

	interface Props {
		label: string;
		/** What the confirm panel says, e.g. "Saved in the keyboard. Restore original undoes it." */
		warning: string;
		/** Optional frozen target/diff summary shown above the warning (e.g. "Profile 1 · Esc · A → B"). */
		summary?: string;
		/** When this value changes while confirmation is open, confirmation auto-cancels. */
		snapshotKey?: string;
		/** Optional controlled open state so a view can allow at most one open confirmation at a time. */
		isOpen?: boolean;
		onopenchange?: (open: boolean) => void;
		disabled?: boolean;
		busy?: boolean;
		/** Quiet (outline) style for secondary actions. */
		quiet?: boolean;
		onconfirm: () => void;
	}
	let { label, warning, summary, snapshotKey, isOpen, onopenchange, disabled = false, busy = false, quiet = false, onconfirm }: Props = $props();
	let asking = $state(false);
	let frozenSummary = $state<string | null>(null);
	let frozenWarning = $state('');
	let frozenSnapshot = $state<string | undefined>(undefined);
	let triggerBtn: HTMLButtonElement | undefined = $state();
	let confirmBtn: HTMLButtonElement | undefined = $state();
	let restoreFocusAfterBusy = $state(false);
	let wasBusy = false;

	function open() {
		if (disabled || busy) return;
		frozenSummary = summary ?? null;
		frozenWarning = warning;
		frozenSnapshot = snapshotKey;
		asking = true;
		onopenchange?.(true);
	}

	async function close(returnFocus: boolean) {
		if (!asking) return;
		asking = false;
		onopenchange?.(false);
		if (returnFocus) {
			await tick();
			triggerBtn?.focus();
		}
	}

	async function confirm() {
		if (!asking) return;
		if (disabled || busy || (frozenSnapshot !== undefined && snapshotKey !== frozenSnapshot)) {
			await close(true);
			return;
		}
		asking = false;
		onopenchange?.(false);
		restoreFocusAfterBusy = true;
		onconfirm();
		await tick();
		if (triggerBtn && !triggerBtn.disabled) {
			restoreFocusAfterBusy = false;
			triggerBtn.focus();
		}
	}

	$effect(() => {
		if (asking) confirmBtn?.focus();
	});
	$effect(() => {
		if ((disabled || busy) && asking) {
			asking = false;
			onopenchange?.(false);
		}
	});
	$effect(() => {
		if (asking && snapshotKey !== frozenSnapshot) {
			asking = false;
			onopenchange?.(false);
		}
	});
	$effect(() => {
		if (isOpen === false && asking) {
			asking = false;
		}
	});
	$effect(() => {
		const isBusy = busy;
		const isDisabled = disabled;
		const isAsking = asking;
		if (wasBusy && !isBusy && restoreFocusAfterBusy) {
			restoreFocusAfterBusy = false;
			if (!isAsking && !isDisabled && typeof document !== 'undefined' && (!document.activeElement || document.activeElement === document.body)) {
				tick().then(() => triggerBtn?.focus());
			}
		}
		wasBusy = isBusy;
	});
</script>

<div class="write">
	{#if !asking}
		<button bind:this={triggerBtn} type="button" class={quiet ? 'btn-quiet' : 'btn'} disabled={disabled || busy} onclick={open}>
			{busy ? 'Saving…' : label}
		</button>
	{:else}
		<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
		<div
			class="confirm"
			role="group"
			aria-label="Confirm"
			tabindex="-1"
			in:fade={{ duration: ms(160) }}
			onkeydown={(e) => {
				if (e.key === 'Escape') {
					e.preventDefault();
					e.stopPropagation();
					close(true);
				}
			}}
		>
			<div class="copy">
				{#if frozenSummary}<p class="summary">{frozenSummary}</p>{/if}
				<p>{frozenWarning}</p>
			</div>
			<div class="row">
				<button
					bind:this={confirmBtn}
					type="button"
					class="btn"
					onclick={confirm}
					onkeydown={(e) => {
						if (e.repeat && (e.key === 'Enter' || e.key === ' ')) e.preventDefault();
					}}
				>
					Confirm
				</button>
				<button type="button" class="btn-quiet" onclick={() => close(true)}>Cancel</button>
			</div>
		</div>
	{/if}
</div>

<style>
	.write {
		display: grid;
		justify-items: start;
	}
	.confirm {
		display: grid;
		gap: 12px;
		width: 100%;
		padding: 14px;
		border-radius: var(--radius-lg);
		background: var(--color-surface-2);
	}
	.copy {
		display: grid;
		gap: 4px;
	}
	.confirm p {
		margin: 0;
		color: var(--color-ink-2);
		font-size: 13px;
		line-height: 1.5;
		max-width: 52ch;
	}
	.confirm p.summary {
		color: var(--color-ink);
		font-weight: 600;
	}
	.row {
		display: flex;
		gap: 8px;
	}
</style>
