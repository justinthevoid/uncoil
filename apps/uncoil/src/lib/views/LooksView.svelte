<script lang="ts">
	// Saved looks: name the lighting on the desk, switch with a click, share a look as a file, and have one
	// switch on while a program is in front (the engine does that; it never changes the config).
	import { tick } from 'svelte';
	import { fade } from 'svelte/transition';
	import { Check, Download, FolderOpen, Plus, RefreshCw, SlidersHorizontal, Trash2, Undo2, X } from '@lucide/svelte';
	import Workspace from '#lib/components/Workspace.svelte';
	import LookSwatch from '#lib/components/LookSwatch.svelte';
	import { daemon, exportLook, getDesk, readLook } from '#lib/api.ts';
	import { joinWords } from '#lib/checks.ts';
	import { errorText } from '#lib/daemon.svelte.ts';
	import { addProgram, applyLook, deleteLook, describe, findLook, freeName, importLook, looksPage, MAX_NAME, removeProgram, renameLook, replaceLook, replaceLookFromFile, saveLook, shows, undo } from '#lib/looks.svelte.ts';
	import { ms } from '#lib/motion.ts';
	import { pageTitle } from '#lib/pages.ts';
	import { app, deskSources } from '#lib/state.svelte.ts';
	import type { Config, DeskDevice, Look, OpenProgram } from '#lib/types.ts';

	let { config }: { config: Config } = $props();
	const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);

	const looks = $derived(config.looks ?? []);
	const open = $derived(looks.find((l) => l.name === looksPage.open) ?? null);
	const saved = $derived(looks.some((l) => shows(config, l)));
	/** The look the engine shows because its program is in front. */
	const auto = $derived(app.status?.look ?? null);

	// The desk the swatches draw: what is connected, where it sits.
	let desk = $state.raw<DeskDevice[]>([]);
	const deskKey = $derived(`${deskSources().key}|${JSON.stringify(config.desk ?? {})}`);
	$effect(() => {
		deskKey;
		let current = true;
		const src = deskSources();
		getDesk($state.snapshot(config) as Config, src.connected, src.external)
			.then((d) => current && (desk = d))
			.catch(() => {});
		return () => (current = false);
	});

	let result = $state<{ ok: boolean; text: string } | null>(null);
	let savingFile = $state(false);
	let pendingImport = $state<{ look: Look; existingName: string; newName: string } | null>(null);
	let nameField: HTMLInputElement | undefined = $state();
	let importNameField: HTMLInputElement | undefined = $state();
	let picker: HTMLInputElement | undefined = $state();

	const conflicting = $derived(pendingImport ? (findLook(config, pendingImport.existingName) ?? null) : null);
	const importNewTrimmed = $derived(pendingImport?.newName.trim() ?? '');
	const importNameConflict = $derived(pendingImport && importNewTrimmed ? (findLook(config, importNewTrimmed) ?? null) : null);

	async function save() {
		result = null;
		pendingImport = null;
		saveLook(config);
		await tick();
		nameField?.focus();
		nameField?.select();
	}

	async function share(l: Look) {
		if (savingFile) return;
		savingFile = true;
		result = null;
		try {
			const savedName = await exportLook($state.snapshot(l) as Look);
			if (savedName !== null) result = { ok: true, text: `Saved as “${savedName}”.` };
		} catch (e) {
			result = { ok: false, text: errorText(e) };
		} finally {
			savingFile = false;
		}
	}

	async function load(e: Event & { currentTarget: HTMLInputElement }) {
		const file = e.currentTarget.files?.[0];
		// so choosing the same file again counts as a change
		e.currentTarget.value = '';
		if (!file) return;
		try {
			// the engine refuses bigger files; don't read one to find out
			if (file.size > 1024 * 1024) throw new Error("This file isn't an uncoil look.");
			const incoming = await readLook(await file.text());
			const existing = findLook(config, incoming.name);
			if (existing) {
				result = null;
				pendingImport = { look: incoming, existingName: existing.name, newName: freeName(config, incoming.name) };
				await tick();
				importNameField?.focus();
				importNameField?.select();
				return;
			}
			pendingImport = null;
			const name = importLook(config, incoming);
			result = { ok: true, text: `Added ${name}. Click it to put it on your desk.` };
		} catch (err) {
			result = { ok: false, text: errorText(err) };
		}
	}

	function cancelImport() {
		pendingImport = null;
	}

	function confirmReplaceImport() {
		if (!pendingImport) return;
		const { look: incoming, existingName } = pendingImport;
		const target = findLook(config, existingName);
		pendingImport = null;
		if (target) {
			replaceLookFromFile(config, target, incoming);
			result = {
				ok: true,
				text: shows(config, target) ? `Replaced ${target.name}.` : `Replaced ${target.name}. Click it to put it on your desk.`
			};
		} else {
			const name = importLook(config, incoming);
			result = { ok: true, text: `Added ${name}. Click it to put it on your desk.` };
		}
	}

	function confirmRenameImport(e: SubmitEvent) {
		e.preventDefault();
		if (!pendingImport || !importNewTrimmed || importNameConflict) return;
		const name = importLook(config, pendingImport.look, importNewTrimmed);
		pendingImport = null;
		result = { ok: true, text: `Added ${name}. Click it to put it on your desk.` };
	}

	// ---- programs ---------------------------------------------------------------------------------
	let running = $state.raw<OpenProgram[]>([]);
	let typed = $state('');
	async function listPrograms() {
		// an engine that isn't running (or is older) just leaves the field to typing
		running = await daemon<OpenProgram[]>('programs').catch(() => []);
	}
	// ready before the field is used, and read again each time it is
	$effect(() => {
		if (looksPage.open && !isMac) void listPrograms();
	});
	function submitProgram(e: SubmitEvent) {
		e.preventDefault();
		if (!open) return;
		addProgram(config, open, typed);
		typed = '';
	}
	const bare = (p: string) => p.replace(/\.exe$/i, '');
</script>

<svelte:window onkeydown={(e) => { if (pendingImport && e.key === 'Escape') cancelImport(); }} />

<Workspace title={pageTitle('looks')} subtitle="Lighting you've saved. Click a look to put it on your desk." panelLabel="Look details">
	{#snippet tools()}
		<input bind:this={picker} type="file" accept=".json" hidden onchange={load} />
		<button type="button" class="btn-quiet" onclick={() => picker?.click()}><FolderOpen size={14} />Open a look file</button>
		<button type="button" class={saved ? 'btn-quiet' : 'btn'} onclick={save}><Plus size={14} />Save current lighting</button>
	{/snippet}

	{#if looksPage.undo}
		<div class="undo" role="status">
			<span>{looksPage.undo.text}</span>
			<button type="button" class="btn-quiet" onclick={() => undo(config)}><Undo2 size={14} />Undo</button>
		</div>
	{/if}
	{#if result}<p class={['outcome', { bad: !result.ok }]} role={result.ok ? 'status' : 'alert'}>{result.text}</p>{/if}

	{#if pendingImport}
		<div class="conflict" role="region" aria-labelledby="import-conflict-title" in:fade={{ duration: ms(160) }}>
			<div class="conflict-head">
				<span class="conflict-swatch"><LookSwatch look={pendingImport.look} {desk} /></span>
				<div class="conflict-copy">
					<h2 id="import-conflict-title" class="section-title">A look named “{pendingImport.existingName}” already exists</h2>
					<p class="hint">{describe(pendingImport.look)} · Replace its lighting{isMac ? '' : ' (its program rules stay)'}, or import this file under a new name.</p>
				</div>
			</div>
			<form class="conflict-rename" onsubmit={confirmRenameImport}>
				<input bind:this={importNameField} class="input" type="text" maxlength={MAX_NAME} bind:value={pendingImport.newName} aria-label="New look name" placeholder="New look name" />
				<button type="submit" class="btn" disabled={!importNewTrimmed || !!importNameConflict}>Import with new name</button>
			</form>
			{#if importNameConflict}
				<p class="hint conflict-warn" role="status">A look named “{importNameConflict.name}” already exists. Choose another name or replace it instead.</p>
			{/if}
			<div class="conflict-actions">
				{#if conflicting}
					<button type="button" class="btn-quiet" onclick={confirmReplaceImport}><RefreshCw size={14} />Replace existing</button>
				{/if}
				<button type="button" class="btn-quiet" onclick={cancelImport}>Cancel</button>
			</div>
		</div>
	{/if}

	{#if looks.length}
		<ul class="cards">
			{#each looks as l (l.name)}
				{const on = $derived(shows(config, l))}
				<li class={['card', { on }]}>
					<button type="button" class="use" aria-pressed={on} onclick={() => { result = null; applyLook(config, l); }}>
						<span class="swatch"><LookSwatch look={l} {desk} /></span>
						<span class="name">{#if on}<Check size={14} strokeWidth={2.25} aria-hidden="true" />{/if}<span>{l.name}</span></span>
						<span class="note">{describe(l)}</span>
						{#if auto === l.name}
							<span class="note now">On your desk now: its program is in front</span>
						{:else if l.programs?.length && !isMac}
							<span class="note">Switches on for {joinWords(l.programs.map(bare))}</span>
						{/if}
					</button>
					<button type="button" class="more" aria-label="Details of {l.name}" aria-pressed={open === l} title="Rename, share, choose programs" onclick={() => { result = null; looksPage.open = open === l ? null : l.name; }}>
						<SlidersHorizontal size={15} strokeWidth={1.75} />
					</button>
				</li>
			{/each}
		</ul>
	{:else}
		<p class="empty">No looks yet. Set up your lighting on the Lighting or Studio page, then save it here to come back to it with one click.</p>
	{/if}

	{#snippet panel()}
		{#if open}
			<div class="details">
				<label class="field">
					<span class="label">Name</span>
					<input bind:this={nameField} class="input" type="text" maxlength={MAX_NAME} value={open.name}
						onkeydown={(e) => e.key === 'Enter' && e.currentTarget.blur()}
						onchange={(e) => { const field = e.currentTarget; if (open) renameLook(config, open, field.value); field.value = open?.name ?? ''; }} />
				</label>

				{#if !isMac}
					<section aria-labelledby="programs-title">
						<h2 id="programs-title" class="section-title">Switch on for a program</h2>
						<p class="hint">While one of these is in front, your desk shows this look. After that it goes back to what you had.</p>
						{#if open.programs?.length}
							<ul class="programs">
								{#each open.programs as p (p)}
									<li>
										<span>{p}</span>
										<button type="button" aria-label="Remove {p}" title="Remove" onclick={() => open && removeProgram(open, p)}><X size={14} strokeWidth={1.75} /></button>
									</li>
								{/each}
							</ul>
						{/if}
						<form onsubmit={submitProgram}>
							<input class="input" type="text" list="running-programs" bind:value={typed} onfocus={listPrograms} placeholder="Such as game.exe" aria-label="Program" spellcheck="false" autocomplete="off" />
							<datalist id="running-programs">
								{#each running as p (p.exe)}<option value={p.exe}>{p.title}</option>{/each}
							</datalist>
							<button type="submit" class="btn-quiet" disabled={!typed.trim()}>Add</button>
						</form>
						<p class="hint">uncoil reads only the name of the program in front, and only while a look needs it.</p>
					</section>
				{/if}

				<div class="actions">
					<button type="button" class="btn-quiet" disabled={shows(config, open)} title={shows(config, open) ? 'Your desk already shows this look' : undefined} onclick={() => { result = null; if (open) replaceLook(config, open); }}><RefreshCw size={14} />Replace with current lighting</button>
					<button type="button" class="btn-quiet" disabled={savingFile} onclick={() => open && share(open)}><Download size={14} />Save as a file to share</button>
					<button type="button" class="btn-quiet" onclick={() => { result = null; if (open) deleteLook(config, open); }}><Trash2 size={14} />Delete</button>
				</div>
				<p class="hint">A shared file holds the name and the lighting{isMac ? '' : ', not your programs'}.</p>
			</div>
		{:else}
			<h2 class="section-title">About looks</h2>
			<p class="hint">A look keeps the effect, brightness and saturation, including different effects per device. Open a look's details to rename or share it{isMac ? '' : ', or to switch it on for a game or app'}. The {isMac ? 'menu bar' : 'tray'} menu lists your looks too.</p>
		{/if}
	{/snippet}
</Workspace>

<style>
	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.cards {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(210px, 1fr));
		gap: 10px;
	}
	.card {
		position: relative;
		border: 1px solid var(--color-seam);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
		transition:
			border-color var(--t-mid) var(--ease),
			box-shadow var(--t-mid) var(--ease);
	}
	.card:hover {
		border-color: var(--color-seam-2);
	}
	.card.on {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	.use {
		display: grid;
		align-content: start;
		gap: 2px;
		width: 100%;
		height: 100%;
		padding: 7px 7px 10px;
		border: 0;
		border-radius: var(--radius-lg);
		background: none;
		text-align: left;
	}
	.swatch {
		display: block;
		height: 92px;
		margin-bottom: 6px;
	}
	.name {
		display: flex;
		align-items: center;
		gap: 5px;
		min-width: 0;
		padding: 0 34px 0 3px;
		font-weight: 600;
	}
	.name span {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.name :global(svg) {
		flex: none;
	}
	.note {
		padding: 0 34px 0 3px;
		color: var(--color-ink-3);
		font-size: 11.5px;
		line-height: 1.4;
		overflow-wrap: anywhere;
	}
	.now {
		color: var(--color-ink);
		font-weight: 500;
	}
	.more,
	.programs button {
		display: grid;
		place-items: center;
		width: 28px;
		height: 28px;
		border: 0;
		border-radius: var(--radius);
		background: none;
		color: var(--color-ink-3);
	}
	.more {
		position: absolute;
		top: 103px;
		right: 7px;
	}
	.more:hover,
	.more[aria-pressed='true'],
	.programs button:hover {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.undo {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 8px 8px 8px 14px;
		border: var(--hair);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
		color: var(--color-ink-2);
	}
	.undo span {
		margin-right: auto;
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.conflict {
		display: grid;
		gap: 12px;
		padding: 14px;
		border: var(--hair-strong);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
	}
	.conflict-head {
		display: flex;
		align-items: center;
		gap: 12px;
		min-width: 0;
	}
	.conflict-swatch {
		display: block;
		flex: none;
		width: 88px;
		height: 52px;
	}
	.conflict-copy {
		display: grid;
		gap: 3px;
		min-width: 0;
		overflow-wrap: anywhere;
	}
	.conflict-rename {
		gap: 8px;
	}
	.conflict-actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px;
	}
	.conflict-warn {
		color: var(--color-warn);
	}
	.empty {
		max-width: 52ch;
		margin: 0;
		color: var(--color-ink-2);
	}
	.details {
		display: grid;
		gap: 22px;
	}
	.field,
	section {
		display: grid;
		gap: 8px;
		min-width: 0;
	}
	.hint {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
	}
	h2 + .hint {
		margin-top: 2px;
	}
	.programs {
		display: grid;
		gap: 2px;
	}
	.programs li {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 2px 4px 2px 10px;
		border-radius: var(--radius);
		background: var(--color-surface);
	}
	.programs span {
		margin-right: auto;
		min-width: 0;
		overflow-wrap: anywhere;
	}
	form {
		display: grid;
		grid-template-columns: minmax(0, 1fr) auto;
		gap: 6px;
	}
	.actions {
		display: grid;
		gap: 6px;
	}
	.actions .btn-quiet {
		justify-content: flex-start;
	}
</style>
