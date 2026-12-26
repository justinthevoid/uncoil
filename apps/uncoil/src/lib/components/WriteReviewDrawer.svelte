<script lang="ts" module>
	export interface StagedWriteItem {
		id: string;
		label: string;
		before: string;
		after: string;
		kind?: 'set' | 'reset';
	}

	export type StagedWriteStatus = 'verified' | 'unchanged' | 'mismatch' | 'failed' | 'skipped';

	export interface StagedWriteOutcome {
		id: string;
		label: string;
		status: StagedWriteStatus;
		detail: string;
	}
</script>

<script lang="ts">
	// Sticky single-device onboard write review drawer. Freezing the staged items, warning, and
	// snapshotKey when opening Review guarantees the user always confirms the exact batch they inspected.
	import { tick } from 'svelte';
	import { fade } from 'svelte/transition';
	import { X } from '@lucide/svelte';
	import { ms } from '#lib/motion.ts';

	interface Props {
		deviceName: string;
		items: StagedWriteItem[];
		warning: string;
		snapshotKey: string;
		disabled?: boolean;
		busy?: boolean;
		results?: StagedWriteOutcome[] | null;
		onremove?: (id: string) => void;
		ondiscard: () => void;
		onconfirm: () => void;
		ondismissresults?: () => void;
	}

	let {
		deviceName,
		items,
		warning,
		snapshotKey,
		disabled = false,
		busy = false,
		results = null,
		onremove,
		ondiscard,
		onconfirm,
		ondismissresults
	}: Props = $props();

	let reviewing = $state(false);
	let frozenItems = $state<StagedWriteItem[]>([]);
	let frozenWarning = $state('');
	let frozenSnapshot = $state('');
	let frozenDeviceName = $state('');
	let reviewBtn: HTMLButtonElement | undefined = $state();
	let confirmBtn: HTMLButtonElement | undefined = $state();
	let confirmPanel: HTMLDivElement | undefined = $state();
	let resultsEl: HTMLDivElement | undefined = $state();
	let restoreFocusAfterBusy = $state(false);
	let wasBusy = false;

	const STATUS_LABELS: Record<StagedWriteStatus, string> = {
		verified: 'Verified',
		unchanged: 'Unchanged',
		mismatch: 'Mismatch',
		failed: 'Failed',
		skipped: 'Skipped'
	};

	const resultsSummary = $derived.by(() => {
		if (!results?.length) return '';
		const counts = { verified: 0, unchanged: 0, mismatch: 0, failed: 0, skipped: 0 };
		for (const r of results) counts[r.status]++;
		const parts: string[] = [];
		if (counts.verified) parts.push(`${counts.verified} verified`);
		if (counts.unchanged) parts.push(`${counts.unchanged} unchanged`);
		if (counts.mismatch) parts.push(`${counts.mismatch} mismatch`);
		if (counts.failed) parts.push(`${counts.failed} failed`);
		if (counts.skipped) parts.push(`${counts.skipped} skipped`);
		const hasProblem = counts.mismatch > 0 || counts.failed > 0 || counts.skipped > 0;
		const hasSuccess = counts.verified > 0 || counts.unchanged > 0;
		if (hasProblem && hasSuccess) return `Saved partially — ${parts.join(', ')}`;
		if (hasProblem) {
			if (counts.mismatch && !counts.failed && !counts.skipped) return `Write did not verify — ${parts.join(', ')}`;
			return `Could not save all changes — ${parts.join(', ')}`;
		}
		if (counts.verified === 0 && counts.unchanged > 0) return `Nothing written — ${parts.join(', ')}`;
		return `Saved to ${deviceName} — ${parts.join(', ')}`;
	});

	const resultsHaveProblem = $derived(
		!!results?.some((r) => r.status === 'mismatch' || r.status === 'failed' || r.status === 'skipped')
	);

	function openReview() {
		if (disabled || busy || items.length === 0) return;
		frozenItems = items.map((item) => ({ ...item }));
		frozenWarning = warning;
		frozenSnapshot = snapshotKey;
		frozenDeviceName = deviceName;
		reviewing = true;
	}

	async function close(returnFocus: boolean) {
		if (!reviewing) return;
		reviewing = false;
		if (returnFocus) {
			await tick();
			reviewBtn?.focus();
		}
	}

	async function confirm() {
		if (!reviewing) return;
		if (disabled || busy || items.length === 0 || snapshotKey !== frozenSnapshot) {
			await close(true);
			return;
		}
		reviewing = false;
		restoreFocusAfterBusy = true;
		onconfirm();
		await tick();
		if (reviewBtn && !reviewBtn.disabled) {
			restoreFocusAfterBusy = false;
			reviewBtn.focus();
		}
	}

	$effect(() => {
		if (reviewing) confirmBtn?.focus();
	});

	$effect(() => {
		if (reviewing && (disabled || busy || items.length === 0)) {
			reviewing = false;
		}
	});

	$effect(() => {
		if (reviewing && snapshotKey !== frozenSnapshot) {
			const hadFocus = typeof document !== 'undefined' && !!confirmPanel?.contains(document.activeElement);
			reviewing = false;
			if (hadFocus && !disabled && !busy && items.length > 0) {
				tick().then(() => reviewBtn?.focus());
			}
		}
	});

	$effect(() => {
		const isBusy = busy;
		const isDisabled = disabled;
		const isReviewing = reviewing;
		if (wasBusy && !isBusy && restoreFocusAfterBusy) {
			restoreFocusAfterBusy = false;
			if (!isReviewing && typeof document !== 'undefined' && (!document.activeElement || document.activeElement === document.body)) {
				tick().then(() => {
					if (reviewBtn && !isDisabled && !reviewBtn.disabled) {
						reviewBtn.focus();
					} else {
						resultsEl?.focus();
					}
				});
			}
		}
		wasBusy = isBusy;
	});
</script>

{#if items.length > 0 || (results && results.length > 0)}
	<section class="drawer" aria-label="Onboard changes for {deviceName}" in:fade={{ duration: ms(160) }}>
		{#if results && results.length > 0}
			<div bind:this={resultsEl} class="results" class:has-problem={resultsHaveProblem} role="status" aria-live="polite" tabindex="-1">
				<div class="results-head">
					<p class="results-summary">{resultsSummary}</p>
					{#if ondismissresults}
						<button type="button" class="btn-quiet dismiss-btn" onclick={ondismissresults}>Dismiss</button>
					{/if}
				</div>
				<ul class="results-list">
					{#each results as r (r.id)}
						<li class="result-row">
							<span class="status-badge status-{r.status}">
								<span class="status-dot" aria-hidden="true"></span>{STATUS_LABELS[r.status]}
							</span>
							<div class="result-copy">
								<span class="result-label">{r.label}</span>
								<span class="result-detail selectable">{r.detail}</span>
							</div>
						</li>
					{/each}
				</ul>
			</div>
		{/if}

		{#if items.length > 0}
			{#if !reviewing}
				<div class="summary-bar">
					<div class="summary-left">
						<span class="changed-dot" aria-hidden="true"></span>
						<span class="summary-text">
							{items.length} unsaved {items.length === 1 ? 'change' : 'changes'} for {deviceName}
						</span>
					</div>
					<div class="summary-actions">
						<button
							type="button"
							class="btn-quiet"
							disabled={busy}
							onclick={() => {
								close(false);
								ondiscard();
							}}
						>
							Discard all
						</button>
						<button
							bind:this={reviewBtn}
							type="button"
							class="btn"
							disabled={disabled || busy || items.length === 0}
							onclick={openReview}
						>
							{busy ? `Saving to ${deviceName}…` : `Review & save to ${deviceName}`}
						</button>
					</div>
				</div>

				<ul class="items-list" aria-label="Staged changes">
					{#each items as item (item.id)}
						<li class="item-row">
							<div class="item-text">
								<span class="item-label">{item.label}</span>
								{#if item.kind === 'reset'}
									<span class="kind-tag">Restore</span>
								{/if}
								<span class="item-sep" aria-hidden="true">·</span>
								<span class="item-diff">{item.before} → {item.after}</span>
							</div>
							{#if onremove}
								<button
									type="button"
									class="remove-btn"
									aria-label="Remove {item.label}"
									title="Remove staged change"
									disabled={busy}
									onclick={() => onremove(item.id)}
								>
									<X size={13} strokeWidth={2} aria-hidden="true" />
								</button>
							{/if}
						</li>
					{/each}
				</ul>
			{:else}
				<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
				<div
					bind:this={confirmPanel}
					class="confirm"
					role="group"
					aria-label="Confirm onboard save"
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
					<h3 class="confirm-title">
						Save {frozenItems.length} {frozenItems.length === 1 ? 'change' : 'changes'} to {frozenDeviceName}?
					</h3>
					<ul class="items-list frozen">
						{#each frozenItems as item (item.id)}
							<li class="item-row">
								<div class="item-text">
									<span class="item-label">{item.label}</span>
									{#if item.kind === 'reset'}
										<span class="kind-tag">Restore</span>
									{/if}
									<span class="item-sep" aria-hidden="true">·</span>
									<span class="item-diff">{item.before} → {item.after}</span>
								</div>
							</li>
						{/each}
					</ul>
					<p class="warn">{frozenWarning}</p>
					<div class="confirm-actions">
						<button
							bind:this={confirmBtn}
							type="button"
							class="btn"
							onclick={confirm}
							onkeydown={(e) => {
								if (e.repeat && (e.key === 'Enter' || e.key === ' ')) e.preventDefault();
							}}
						>
							Confirm save
						</button>
						<button type="button" class="btn-quiet" onclick={() => close(true)}>Cancel</button>
					</div>
				</div>
			{/if}
		{/if}
	</section>
{/if}

<style>
	.drawer {
		position: sticky;
		bottom: 0;
		z-index: 10;
		display: grid;
		gap: 12px;
		padding: 14px 16px;
		border: var(--hair-strong);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
	}
	.summary-bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 10px 14px;
	}
	.summary-left {
		display: flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
	}
	.changed-dot {
		width: 8px;
		height: 8px;
		flex: none;
		border-radius: 50%;
		background: var(--color-changed);
	}
	.summary-text {
		color: var(--color-ink);
		font-weight: 600;
		font-size: 13px;
	}
	.summary-actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px;
	}
	.items-list {
		display: grid;
		gap: 4px;
		max-height: 180px;
		overflow-y: auto;
		margin: 0;
		padding: 8px 0 0;
		border-top: var(--hair);
		list-style: none;
	}
	.items-list.frozen {
		padding-top: 8px;
		border-top-color: var(--color-seam-2);
	}
	.item-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
		min-height: 26px;
		font-size: 12.5px;
		line-height: 1.4;
	}
	.item-text {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 4px 6px;
		min-width: 0;
	}
	.item-label {
		color: var(--color-ink);
		font-weight: 500;
	}
	.item-sep {
		color: var(--color-ink-4);
	}
	.item-diff {
		color: var(--color-ink-2);
	}
	.kind-tag {
		display: inline-flex;
		align-items: center;
		padding: 0 5px;
		border: var(--hair);
		border-radius: var(--radius-sm);
		background: var(--color-raised);
		color: var(--color-ink-3);
		font-size: 11px;
		font-weight: 500;
		line-height: 16px;
	}
	.remove-btn {
		display: grid;
		place-items: center;
		width: 24px;
		height: 24px;
		flex: none;
		padding: 0;
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		color: var(--color-ink-3);
	}
	.remove-btn:hover:not(:disabled) {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.remove-btn:disabled {
		opacity: 0.35;
	}
	.remove-btn:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 1px;
	}
	.confirm {
		display: grid;
		gap: 10px;
		padding: 14px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-surface-2);
	}
	.confirm-title {
		margin: 0;
		font-family: var(--font-display);
		font-size: 14px;
		font-weight: 600;
		color: var(--color-ink);
	}
	.warn {
		margin: 0;
		color: var(--color-ink-2);
		font-size: 12.5px;
		line-height: 1.5;
		max-width: 68ch;
	}
	.confirm-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
	.results {
		display: grid;
		gap: 8px;
		padding: 12px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-raised);
	}
	.results.has-problem {
		border-color: var(--color-warn);
	}
	.results:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
	}
	.results-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
	}
	.results-summary {
		margin: 0;
		color: var(--color-ink);
		font-size: 12.5px;
		font-weight: 600;
	}
	.dismiss-btn {
		height: 28px;
		padding: 0 10px;
		font-size: 12px;
	}
	.results-list {
		display: grid;
		gap: 6px;
		max-height: 180px;
		overflow-y: auto;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.result-row {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr);
		align-items: baseline;
		gap: 10px;
		font-size: 12px;
		line-height: 1.45;
	}
	.status-badge {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		padding: 1px 7px;
		border: var(--hair);
		border-radius: var(--radius-sm);
		background: var(--color-surface);
		color: var(--color-ink-2);
		font-size: 11px;
		font-weight: 600;
		line-height: 16px;
		white-space: nowrap;
	}
	.status-dot {
		width: 6px;
		height: 6px;
		border-radius: 50%;
		flex: none;
		background: var(--color-ink-3);
	}
	.status-verified .status-dot {
		background: var(--color-ok);
	}
	.status-unchanged .status-dot {
		background: var(--color-ink-3);
	}
	.status-mismatch,
	.status-failed {
		border-color: var(--color-warn);
		color: var(--color-warn);
	}
	.status-mismatch .status-dot,
	.status-failed .status-dot {
		background: var(--color-warn);
	}
	.status-skipped {
		color: var(--color-ink-3);
	}
	.status-skipped .status-dot {
		background: var(--color-ink-4);
	}
	.result-copy {
		display: flex;
		flex-wrap: wrap;
		gap: 2px 8px;
		min-width: 0;
	}
	.result-label {
		color: var(--color-ink);
		font-weight: 600;
	}
	.result-detail {
		color: var(--color-ink-2);
	}
</style>
