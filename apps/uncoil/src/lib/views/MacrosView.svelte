<script lang="ts">
	// Macros stored in the device's own memory: a list, and an editor that writes through the two-step save.
	// Keys play them once they are picked on the Keys (or Buttons) page.
	import { onMount } from 'svelte';
	import { fade } from 'svelte/transition';
	import { Plus } from '@lucide/svelte';
	import Workspace from '#lib/components/Workspace.svelte';
	import WriteButton from '#lib/components/WriteButton.svelte';
	import CheckNotice from '#lib/components/CheckNotice.svelte';
	import PipeUnavailable from '#lib/components/PipeUnavailable.svelte';
	import { pageTitle } from '#lib/pages.ts';
	import { daemon } from '#lib/api.ts';
	import { pipe, loadDevices, errorText, experimentalBadge } from '#lib/daemon.svelte.ts';
	import { locked } from '#lib/checks.ts';
	import { Recorder, toLines } from '#lib/macros.ts';
	import { ms } from '#lib/motion.ts';
	import type { Capabilities, FeatureCheck, MacroEntry, MacroList, WriteResult } from '#lib/types.ts';

	let { deviceId }: { deviceId: string } = $props();

	onMount(() => {
		if (!pipe.loaded) loadDevices();
	});
	const device = $derived(pipe.devices.find((d) => d.id === deviceId) ?? null);
	const isMouse = $derived(device?.kind === 'mouse');
	const word = $derived(isMouse ? 'mouse' : 'keyboard');

	let caps = $state<Capabilities | null>(null);
	let list = $state<MacroList | null>(null);
	let loadError = $state<string | null>(null);
	/** The macro being edited as the device holds it; null for a new one. */
	let open = $state<MacroEntry | null>(null);
	let name = $state('');
	let steps = $state('');
	let busy = $state(false);
	let outcome = $state<{ ok: boolean; text: string } | null>(null);

	const present = $derived(!!device);
	$effect(() => {
		if (!present) return;
		const id = deviceId;
		loadError = null;
		Promise.all([daemon<Capabilities>('capabilities', id), daemon<MacroList>('macro.list', id)])
			.then(([c, l]) => {
				caps = c;
				list = l;
			})
			.catch((e) => (loadError = errorText(e)));
	});

	const isLocked = $derived(locked(caps, 'macros'));
	const onchecks = (checks: FeatureCheck[]) => caps && (caps = { ...caps, checks });
	const title = (m: { id: number; name: string }) => m.name || `Macro ${m.id}`;
	const kb = (n: number) => `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} KB`;

	function edit(m: MacroEntry | null) {
		open = m;
		name = m?.name ?? '';
		steps = toLines(m?.steps ?? '');
	}

	async function pick(id: number | null) {
		stopRecording();
		outcome = null;
		if (id === null) return edit(null);
		busy = true;
		try {
			edit(await daemon<MacroEntry>('macro.get', deviceId, { id }));
		} catch (e) {
			outcome = { ok: false, text: errorText(e) };
		} finally {
			busy = false;
		}
	}

	const dirty = $derived(!!name.trim() && !!steps.trim() && (!open || name.trim() !== open.name || steps.trim() !== toLines(open.steps ?? '')));

	async function write(cmd: 'macro.create' | 'macro.replace' | 'macro.delete') {
		stopRecording();
		busy = true;
		outcome = null;
		try {
			const args = { ...(open ? { id: open.id } : {}), ...(cmd === 'macro.delete' ? {} : { name, steps }), write: true };
			const r = await daemon<WriteResult<MacroEntry | null>>(cmd, deviceId, args);
			edit(r.after);
			outcome = {
				ok: r.verified,
				text: !r.after
					? `Deleted. The ${word} no longer lists it.`
					: r.unchanged
						? 'It was already stored that way.'
						: `Saved. The ${word} reads back the same steps.${cmd === 'macro.create' ? ` Pick it for a ${isMouse ? 'button' : 'key'} on the ${pageTitle(isMouse ? 'buttons' : 'keys')} page.` : ''}`
			};
		} catch (e) {
			outcome = { ok: false, text: errorText(e) };
		}
		// also after a failure: the device's memory may have changed
		try {
			list = await daemon<MacroList>('macro.list', deviceId);
		} catch {
			/* keep the last list */
		}
		busy = false;
	}

	// ---- recording: the app's own window only, and it stops by itself so the keyboard is never trapped ----
	const QUIET_MS = 5000;
	let recorder = $state.raw<Recorder | null>(null);
	let quiet: ReturnType<typeof setTimeout> | undefined;
	function add(lines: string[]) {
		if (lines.length) steps = [steps.trimEnd(), ...lines].filter(Boolean).join('\n');
	}
	function stopRecording() {
		clearTimeout(quiet);
		if (recorder) add(recorder.stop());
		recorder = null;
	}
	function wait() {
		clearTimeout(quiet);
		quiet = setTimeout(stopRecording, QUIET_MS);
	}
	function toggleRecording() {
		if (recorder) return stopRecording();
		recorder = new Recorder();
		wait();
	}
	function onkey(e: KeyboardEvent) {
		if (!recorder) return;
		e.preventDefault();
		e.stopPropagation();
		add(recorder.key(e.type === 'keydown', e.code));
		wait();
	}
	onMount(() => () => clearTimeout(quiet));
</script>

<svelte:window onkeydowncapture={onkey} onkeyupcapture={onkey} onblur={stopRecording} />

{#if !pipe.loaded}
	<p class="loading">Connecting to the engine…</p>
{:else if pipe.unreachable || !device}
	<PipeUnavailable page="macros" unreachable={pipe.unreachable} />
{:else}
	<Workspace title={pageTitle('macros')} badge={experimentalBadge(deviceId)} subtitle="Macros are saved in the {word} itself, so they keep working without uncoil." panelLabel={open ? 'Selected macro' : 'New macro'}>
		{#if loadError}
			<p class="outcome bad" role="alert">{loadError}</p>
		{:else if list}
			<CheckNotice {deviceId} {caps} features={['macros']} {onchecks} />
			<section class="list" aria-labelledby="macros-title">
				<div class="head">
					<h2 id="macros-title" class="section-title">On this {word}</h2>
					<button type="button" class="btn-quiet" onclick={() => pick(null)}><Plus size={15} strokeWidth={1.75} />New macro</button>
				</div>
				{#each list.macros as m (m.id)}
					<button type="button" class="row" aria-pressed={open?.id === m.id} disabled={busy} onclick={() => pick(m.id)}>
						<span class="what">{title(m)}</span>
						<span class="hint">Macro {m.id}</span>
					</button>
				{:else}
					<p class="hint">No macros yet. Make one on the right, then pick it for a {isMouse ? 'button' : 'key'}.</p>
				{/each}
				<p class="hint">
					{kb(list.storage.free_bytes)} of {kb(list.storage.total_bytes)} free, room for {list.storage.max_macros} macros.{#if list.storage.recyclable_bytes}
						{kb(list.storage.recyclable_bytes)} is taken up by deleted macros, which only Razer Synapse can free.{/if}
				</p>
			</section>
		{:else}
			<p class="hint">Reading the {word}…</p>
		{/if}

		{#snippet panel()}
			{#if list}
				<div class="edit">
					<h2 class="kname">{open ? title(open) : 'New macro'}</h2>
					{#if open && open.steps === null}
						<p class="hint">This macro has steps uncoil can't show, such as media keys. It still works. Saving here replaces those steps.</p>
					{/if}
					<fieldset disabled={isLocked || busy}>
						<label><span class="label">Name</span><input class="input" type="text" maxlength="99" autocomplete="off" bind:value={name} /></label>
						<label
							><span class="label">Steps, one per line</span>
							<textarea class="input" rows="10" spellcheck="false" aria-describedby="steps-help" bind:value={steps} readonly={!!recorder}></textarea></label
						>
						<button type="button" class="btn-quiet" aria-pressed={!!recorder} onclick={toggleRecording}>{recorder ? 'Stop recording' : 'Record keys'}</button>
					</fieldset>
					<p class="hint" role="status">{recorder ? 'Press the keys now. Recording stops after 5 seconds without a key.' : ''}</p>
					<div class="hint" id="steps-help">
						<code>tap LCTRL+C</code> presses keys together. <code>wait 200</code> pauses, in milliseconds. <code>down A</code> and <code>up A</code> hold a key.
						<code>click left</code> and <code>wheel up</code> work the mouse.
					</div>
					<div class="actions">
						<WriteButton
							label="Save to {word}"
							warning={open
								? `This replaces the macro in the ${word}'s own memory. ${isMouse ? 'Buttons' : 'Keys'} that play it keep working. The old version's space isn't freed.`
								: `This is saved in the ${word}'s own memory. You can delete it here, but the space it used isn't freed.`}
							disabled={!dirty || isLocked}
							{busy}
							onconfirm={() => write(open ? 'macro.replace' : 'macro.create')}
						/>
						{#if open}
							<WriteButton quiet label="Delete" warning="This removes the macro from the {word}. You can't undo it here." disabled={isLocked} {busy} onconfirm={() => write('macro.delete')} />
						{/if}
					</div>
					{#if outcome}<p class="outcome" class:bad={!outcome.ok} role="status" in:fade={{ duration: ms(160) }}>{outcome.text}</p>{/if}
				</div>
			{/if}
		{/snippet}
	</Workspace>
{/if}

<style>
	.loading {
		margin: 24px 28px;
		color: var(--color-ink-3);
	}
	.list {
		display: grid;
		gap: 6px;
		max-width: 640px;
	}
	.head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		margin-bottom: 4px;
	}
	.row {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		align-items: center;
		gap: 12px;
		height: 40px;
		padding: 0 12px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-surface);
		text-align: left;
	}
	.row:hover {
		border-color: var(--color-seam-2);
	}
	.row[aria-pressed='true'] {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	.what {
		font-weight: 600;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.hint {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.6;
	}
	.hint:empty {
		display: none;
	}
	code {
		padding: 1px 4px;
		border-radius: var(--radius-sm);
		background: var(--color-surface-2);
		color: var(--color-ink-2);
		white-space: nowrap;
	}
	.edit,
	fieldset {
		display: grid;
		gap: 14px;
		min-width: 0;
	}
	fieldset {
		justify-items: start;
		margin: 0;
		padding: 0;
		border: 0;
	}
	fieldset:disabled {
		opacity: 0.45;
	}
	label {
		display: grid;
		gap: 6px;
		width: 100%;
	}
	textarea.input {
		height: auto;
		padding: 8px 10px;
		line-height: 1.6;
		resize: vertical;
	}
	.kname {
		margin: 0;
		font-family: var(--font-display);
		font-size: 22px;
		font-weight: 600;
		overflow-wrap: anywhere;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
	.actions :global(.write:has(.confirm)) {
		flex-basis: 100%;
	}
</style>
