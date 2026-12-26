<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { fade } from 'svelte/transition';
	import Workspace from '#lib/components/Workspace.svelte';
	import { pageTitle } from '#lib/pages.ts';
	import Segmented from '#lib/components/Segmented.svelte';
	import Slider from '#lib/components/Slider.svelte';
	import WriteButton from '#lib/components/WriteButton.svelte';
	import PipeUnavailable from '#lib/components/PipeUnavailable.svelte';
	import Keyboard, { legendFor, type Cap } from '#lib/components/Keyboard.svelte';
	import CheckNotice from '#lib/components/CheckNotice.svelte';
	import { daemon, getDesk } from '#lib/api.ts';
	import { pipe, loadDevices, errorText, experimentalBadge } from '#lib/daemon.svelte.ts';
	import { deskSources } from '#lib/state.svelte.ts';
	import { locked } from '#lib/checks.ts';
	import { keyTitle } from '#lib/keys.ts';
	import { ms } from '#lib/motion.ts';
	import type { ActuationDump, ActuationWriteResult, Capabilities, Config, DeskDevice, FeatureCheck, KeyActuation } from '#lib/types.ts';

	type Scope = 'all' | 'per_key';
	let { config, deviceId }: { config: Config; deviceId: string } = $props();

	let desk = $state<DeskDevice[]>([]);
	let deskLoaded = $state(false);
	let caps = $state<Capabilities | null>(null);
	let dump = $state<ActuationDump | null>(null);
	let selectedProfile = $state<number | null>(null);
	let scope = $state<Scope>('all');
	let selectedIds = $state<Set<number>>(new Set());
	let loading = $state(false);
	let loadError = $state<string | null>(null);

	let draftTenths = $state(12);
	let picked = $state(false);
	let busy = $state(false);
	let outcome = $state<{ ok: boolean; text: string } | null>(null);

	onMount(() => {
		if (!pipe.loaded) loadDevices();
	});

	const deskKey = $derived(deskSources().key);
	$effect(() => {
		deskKey;
		const src = untrack(deskSources);
		const cfg = untrack(() => $state.snapshot(config)) as Config;
		getDesk(cfg, src.connected, src.external)
			.then((d) => (desk = d))
			.catch(() => {})
			.finally(() => (deskLoaded = true));
	});

	const device = $derived(pipe.devices.find((d) => d.id === deviceId) ?? null);
	const actCaps = $derived(caps?.actuation ?? null);
	const minTenths = $derived(actCaps?.min_tenths ?? 1);
	const maxTenths = $derived(actCaps?.max_tenths ?? 27);
	const stepTenths = $derived(actCaps?.step_tenths ?? 1);
	const isLocked = $derived(locked(caps, 'actuation'));
	const onchecks = (checks: FeatureCheck[]) => caps && (caps = { ...caps, checks });

	const formatNum = (t: number) => `${Math.floor(t / 10)}.${t % 10}`;
	const formatMm = (t: number) => `${formatNum(t)} mm`;

	async function load(id: string, profile: number | null) {
		loading = true;
		loadError = null;
		try {
			const c = caps?.id === id ? caps : await daemon<Capabilities>('capabilities', id);
			const d = await daemon<ActuationDump>('actuation.dump', id, profile !== null ? { profile } : {});
			caps = c;
			dump = d;
			selectedProfile = d.profile;
			const valid = new Set(d.keys.map((k) => k.key));
			const kept = new Set([...selectedIds].filter((k) => valid.has(k)));
			if (kept.size !== selectedIds.size) selectedIds = kept;
		} catch (e) {
			loadError = errorText(e);
		} finally {
			loading = false;
		}
	}

	const present = $derived(!!device);
	$effect(() => {
		const id = deviceId;
		if (present) {
			selectedIds = new Set();
			selectedProfile = null;
			outcome = null;
			untrack(() => load(id, null));
		}
	});

	function switchProfile(p: number) {
		selectedProfile = p;
		outcome = null;
		picked = false;
		load(deviceId, p);
	}

	const rows = $derived(dump?.keys ?? []);
	const byId = $derived(new Map(rows.map((k) => [k.key, k])));
	const actKeys = $derived(actCaps?.keys ?? []);
	const keyByLed = $derived(new Map(actKeys.filter((k) => k.led).map((k) => [k.led!, k.id])));
	const ledById = $derived(new Map(actKeys.filter((k) => k.led).map((k) => [k.id, k.led!])));
	const board = $derived(desk.find((d) => d.id === deviceId && d.kind === 'keyboard') ?? null);

	const keyName = (k: KeyActuation) => {
		const led = ledById.get(k.key) ?? k.led ?? null;
		return led ? legendFor(led) || 'Space' : keyTitle(k.name);
	};

	// Mode-based baseline: mark only keys differing from the board's most common value.
	const modeTenths = $derived.by(() => {
		if (!rows.length) return actCaps?.default_tenths ?? 12;
		const counts = new Map<number, number>();
		for (const k of rows) counts.set(k.press_tenths, (counts.get(k.press_tenths) ?? 0) + 1);
		let best = rows[0].press_tenths;
		let bestCount = -1;
		for (const [val, count] of counts) {
			if (count > bestCount || (count === bestCount && val < best)) {
				best = val;
				bestCount = count;
			}
		}
		return best;
	});
	const outliers = $derived(rows.filter((k) => k.press_tenths !== modeTenths));

	const selectedShapeNames = $derived.by(() => {
		const s = new Set<string>();
		if (scope === 'per_key') {
			for (const id of selectedIds) {
				const led = ledById.get(id);
				if (led) s.add(led);
			}
		}
		return s;
	});

	const capMap = $derived.by(() => {
		const m = new Map<string, Cap>();
		for (const s of board?.shapes ?? []) {
			if (!s.is_key) continue;
			const id = keyByLed.get(s.name);
			const k = id !== undefined ? byId.get(id) : undefined;
			if (!k) {
				m.set(s.name, { fixed: true });
				continue;
			}
			const differs = k.press_tenths !== modeTenths;
			m.set(s.name, {
				sub: formatNum(k.press_tenths),
				gel: differs ? 'yours' : undefined,
				label: `${legendFor(s.name) || 'Space'}: ${formatMm(k.press_tenths)}${differs ? ' (differs from most keys)' : ''}`
			});
		}
		return m;
	});

	function toggleKey(id: number) {
		if (scope !== 'per_key') {
			scope = 'per_key';
			selectedIds = new Set([id]);
		} else {
			const next = new Set(selectedIds);
			if (next.has(id)) next.delete(id);
			else next.add(id);
			selectedIds = next;
		}
		outcome = null;
	}

	function selectOutlier(id: number) {
		scope = 'per_key';
		selectedIds = new Set([id]);
		outcome = null;
	}

	function changeScope(next: Scope) {
		scope = next;
		outcome = null;
		picked = false;
	}

	const targetRows = $derived(scope === 'all' ? rows : rows.filter((k) => selectedIds.has(k.key)));
	const targetValues = $derived([...new Set(targetRows.map((k) => k.press_tenths))].sort((a, b) => a - b));
	const isMixed = $derived(targetValues.length > 1);
	const currentLabel = $derived.by(() => {
		if (!targetRows.length) return 'None selected';
		if (!isMixed) return formatMm(targetValues[0]);
		return `Mixed (${formatNum(targetValues[0])}–${formatMm(targetValues[targetValues.length - 1])})`;
	});

	const overCeiling = $derived(targetValues.some((v) => v > maxTenths));

	// Sync draft when target changes, clamped to the writable range so out-of-range readings stay recoverable.
	const selectionKey = $derived(`${selectedProfile ?? ''}|${scope}|${[...selectedIds].sort((a, b) => a - b).join(',')}`);
	$effect(() => {
		selectionKey;
		const vals = untrack(() => targetValues);
		const lo = untrack(() => minTenths);
		const hi = untrack(() => maxTenths);
		picked = false;
		if (vals.length >= 1) draftTenths = Math.min(hi, Math.max(lo, vals[0]));
	});

	function setDraftMm(v: number) {
		if (!Number.isFinite(v)) return;
		const snapped = Math.round((v * 10) / stepTenths) * stepTenths;
		draftTenths = Math.min(maxTenths, Math.max(minTenths, snapped));
		picked = true;
	}

	function typedMm(e: Event) {
		const raw = (e.currentTarget as HTMLInputElement).value;
		const v = Number(raw);
		if (Number.isFinite(v)) setDraftMm(v);
	}

	const ambiguousRows = $derived(targetRows.filter((k) => k.ambiguous_original));
	const restorableRows = $derived(targetRows.filter((k) => k.has_original && !k.ambiguous_original));
	const dirty = $derived(targetRows.length > 0 && (!isMixed || picked) && targetRows.some((k) => k.press_tenths !== draftTenths));

	const targetTitle = $derived.by(() => {
		if (scope === 'all') return `All ${rows.length} keys`;
		if (targetRows.length === 0) return 'No keys selected';
		if (targetRows.length === 1) return keyName(targetRows[0]);
		return `${targetRows.length} keys selected`;
	});

	const pinnedProfile = $derived(dump?.profile ?? selectedProfile ?? 1);
	const saveWarning = $derived.by(() => {
		const who = scope === 'all' ? `all ${rows.length} keys` : targetRows.length <= 4 ? targetRows.map(keyName).join(', ') : `${targetRows.length} selected keys`;
		return `Saves ${formatMm(draftTenths)} to ${who} on Profile ${pinnedProfile} in the keyboard's onboard memory. Restore original undoes keys changed by uncoil.`;
	});
	const restoreWarning = $derived.by(() => {
		const list = restorableRows
			.slice(0, 8)
			.map((k) => `${keyName(k)} (${k.original_press_tenths ? formatMm(k.original_press_tenths) : 'recorded'})`)
			.join(', ');
		const extra = restorableRows.length > 8 ? ` and ${restorableRows.length - 8} more` : '';
		return `Restores ${restorableRows.length} key(s) on Profile ${pinnedProfile} to their exact recorded original values: ${list}${extra}. Keys uncoil never changed stay untouched.`;
	});

	async function sendWrite(cmd: 'actuation.set' | 'actuation.reset') {
		if (!dump || !targetRows.length) return;
		const profile = dump.profile;
		busy = true;
		outcome = null;
		try {
			const args: Record<string, unknown> = {
				profile,
				all: scope === 'all',
				keys: scope === 'all' ? [] : targetRows.map((k) => `#${k.key}`),
				write: true
			};
			if (cmd === 'actuation.set') args.tenths = draftTenths;
			const r = await daemon<ActuationWriteResult>(cmd, deviceId, args);
			if (!r.verified || r.partial_error) {
				await load(deviceId, profile);
				outcome = {
					ok: false,
					text: `Incomplete write on Profile ${r.profile}: ${r.applied_keys.length} applied, ${r.unchanged_keys.length} unchanged, ${r.unknown_keys.length} unknown.${r.partial_error ? ` ${r.partial_error}` : ''} Refreshed from keyboard.`
				};
				return;
			}
			const afterMap = new Map(r.after.map((k) => [k.key, k]));
			dump = { ...dump, keys: dump.keys.map((k) => afterMap.get(k.key) ?? k) };
			picked = false;
			if (r.unchanged) {
				outcome = { ok: true, text: 'Already set that way. Nothing written.' };
			} else if (cmd === 'actuation.reset') {
				const skipNote = r.skipped_keys.length ? ` (${r.skipped_keys.length} untouched)` : '';
				outcome = { ok: true, text: `Restored ${r.applied_keys.length} key(s) on Profile ${r.profile}${skipNote} and read back.` };
			} else {
				outcome = { ok: true, text: `Saved ${formatMm(draftTenths)} to ${r.applied_keys.length} key(s) on Profile ${r.profile} and read back.` };
			}
		} catch (e) {
			const msg = errorText(e);
			await load(deviceId, profile);
			outcome = { ok: false, text: `${msg} Refreshed from keyboard before retrying.` };
		} finally {
			busy = false;
		}
	}
</script>

{#if !pipe.loaded}
	<p class="loading">Connecting to the engine…</p>
{:else if pipe.unreachable || !device}
	<PipeUnavailable page="actuation" unreachable={pipe.unreachable} />
{:else}
	<Workspace
		title={pageTitle('actuation')}
		badge={experimentalBadge(deviceId)}
		subtitle="Set how far keys travel before they register. Saved directly in the keyboard, per profile."
		panelLabel="Actuation settings"
	>
		{#snippet tools()}
			<div class="tool-row">
				{#if dump && dump.profiles.length > 1}
					<label class="prof">
						<span class="sr-only">Onboard profile</span>
						<select class="input" value={pinnedProfile} disabled={busy || loading} onchange={(e) => switchProfile(Number(e.currentTarget.value))}>
							{#each dump.profiles as p (p)}
								<option value={p}>Profile {p}{dump.active_profile === p ? ' (active)' : ''}</option>
							{/each}
						</select>
					</label>
				{/if}
				<div class="scope">
					<Segmented
						label="Scope"
						options={[
							{ value: 'all' as const, label: 'All keys' },
							{ value: 'per_key' as const, label: 'Per key' }
						]}
						value={scope}
						onchange={changeScope}
					/>
				</div>
			</div>
		{/snippet}

		<div class="map" aria-busy={loading}>
			{#if loadError}
				<p class="outcome bad" role="alert">{loadError}</p>
			{:else if board && caps && dump}
				<Keyboard
					device={board}
					caps={capMap}
					selectedKeys={scope === 'per_key' ? selectedShapeNames : undefined}
					onselect={(led) => keyByLed.has(led) && toggleKey(keyByLed.get(led)!)}
				/>
			{:else if deskLoaded && caps && dump}
				<div class="keylist-wrap">
					<p class="note">No drawing of this keyboard yet. Pick keys from the list.</p>
					<div class="keylist" role="listbox" aria-label="Actuation keys" aria-multiselectable={scope === 'per_key'}>
						{#each rows as k (k.key)}
							{@const differs = k.press_tenths !== modeTenths}
							<button
								type="button"
								role="option"
								aria-selected={scope === 'per_key' && selectedIds.has(k.key)}
								onclick={() => toggleKey(k.key)}
							>
								<span class="bname">{keyName(k)}</span>
								<span class="bdesc">{formatMm(k.press_tenths)}</span>
								{#if differs}<span class="gel" style:background="var(--color-gel-yours)" title="Differs from most keys"></span>{/if}
							</button>
						{/each}
					</div>
				</div>
			{:else}
				<p class="note">Reading actuation points…</p>
			{/if}
		</div>

		<section class="changes" aria-labelledby="outliers-title">
			<h2 id="outliers-title" class="section-title">
				Keys differing from most keys
				<span class="count">
					{#if rows.length === 0}
						No keys loaded
					{:else if outliers.length}
						Most keys: {formatMm(modeTenths)} · {outliers.length} {outliers.length === 1 ? 'key' : 'keys'}
					{:else}
						All {rows.length} keys are at {formatMm(modeTenths)}
					{/if}
				</span>
			</h2>
			{#if outliers.length}
				<div class="rows">
					{#each outliers as k (k.key)}
						<button type="button" class="row" aria-pressed={scope === 'per_key' && selectedIds.has(k.key)} onclick={() => selectOutlier(k.key)}>
							<span class="mk">{keyName(k)}</span>
							<span class="what">{formatMm(k.press_tenths)}</span>
							<span class="kind"><span class="gel" style:background="var(--color-gel-yours)"></span>Differs from most keys</span>
						</button>
					{/each}
				</div>
			{:else if rows.length}
				<p class="empty">Every editable key on Profile {pinnedProfile} shares the same actuation point.</p>
			{/if}
		</section>

		{#snippet panel()}
			<div class="insp" in:fade={{ duration: ms(140) }}>
				<div class="head-row">
					<h2 class="kname">{targetTitle}</h2>
					{#if scope === 'per_key' && selectedIds.size > 0}
						<button type="button" class="clear-btn" onclick={() => (selectedIds = new Set())}>Clear selection</button>
					{/if}
				</div>
				<p class="now"><span class="label">Current on Profile {pinnedProfile}</span>{currentLabel}</p>

				<CheckNotice {deviceId} {caps} features={['actuation']} {onchecks} compact />

				{#if scope === 'per_key' && targetRows.length === 0}
					<p class="note">Click keys on the diagram (or press Space/Enter) to select one or more keys.</p>
				{/if}

				<fieldset class="edit" disabled={isLocked || busy || targetRows.length === 0}>
					<div class="slider-row">
						<div class="sl">
							<Slider
								label="Actuation point"
								min={minTenths / 10}
								max={maxTenths / 10}
								step={stepTenths / 10}
								format={(v) => `${v.toFixed(1)} mm`}
								ends={['Earlier', 'Deeper']}
								disabled={isLocked || busy || targetRows.length === 0}
								bind:value={() => draftTenths / 10, setDraftMm}
							/>
						</div>
						<input
							class="input num mm-input"
							type="number"
							aria-label="Actuation point in millimetres"
							min={minTenths / 10}
							max={maxTenths / 10}
							step={stepTenths / 10}
							value={(draftTenths / 10).toFixed(1)}
							onchange={typedMm}
						/>
					</div>
					{#if isMixed && !picked}
						<p class="note">Selected keys have different depths. Pick a value above to apply to all of them.</p>
					{/if}
					{#if overCeiling}
						<p class="note">Current value is above this keyboard's {formatMm(maxTenths)} working limit. Save a lower value or restore original.</p>
					{/if}
					<p class="note">Existing release gaps are kept when they fit; near {formatMm(minTenths)} the gap tightens so release stays above zero.</p>
				</fieldset>

				{#if ambiguousRows.length > 0}
					<p class="note">Automatic restore skips {ambiguousRows.length} {ambiguousRows.length === 1 ? 'key' : 'keys'} because an earlier write ended ambiguously.</p>
				{/if}

				<div class="actions">
					<WriteButton label="Save to keyboard" warning={saveWarning} disabled={!dirty || isLocked} {busy} onconfirm={() => sendWrite('actuation.set')} />
					<WriteButton
						quiet
						label="Restore original"
						warning={restoreWarning}
						disabled={restorableRows.length === 0 || isLocked}
						{busy}
						onconfirm={() => sendWrite('actuation.reset')}
					/>
				</div>

				{#if outcome}
					<p class="outcome" class:bad={!outcome.ok} role="status" in:fade={{ duration: ms(160) }}>{outcome.text}</p>
				{/if}
			</div>
		{/snippet}
	</Workspace>
{/if}

<style>
	.loading {
		margin: 24px 28px;
		color: var(--color-ink-3);
	}
	.tool-row {
		display: flex;
		align-items: center;
		gap: 10px;
	}
	.prof select {
		height: 32px;
		padding: 0 10px;
	}
	.scope {
		width: 190px;
	}
	.sr-only {
		position: absolute;
		width: 1px;
		height: 1px;
		padding: 0;
		margin: -1px;
		overflow: hidden;
		clip: rect(0, 0, 0, 0);
		white-space: nowrap;
		border: 0;
	}
	.map {
		container: map / inline-size;
		display: grid;
		justify-items: center;
		transition: opacity var(--t-mid) var(--ease);
	}
	.map[aria-busy='true'] {
		opacity: 0.6;
	}
	.map :global(.board) {
		max-width: 900px;
	}
	.keylist-wrap {
		display: grid;
		gap: 10px;
		width: 100%;
	}
	.keylist {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(220px, 1fr));
		gap: 6px;
		max-height: 440px;
		overflow-y: auto;
	}
	.keylist button {
		display: grid;
		grid-template-columns: 1fr auto auto;
		align-items: center;
		gap: 10px;
		height: 38px;
		padding: 0 12px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-surface);
		text-align: left;
	}
	.keylist button[aria-selected='true'] {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	.bname {
		font-weight: 600;
	}
	.bdesc {
		color: var(--color-ink-3);
	}
	.changes {
		display: grid;
		gap: 10px;
		container-type: inline-size;
	}
	@container (max-width: 600px) {
		.changes .rows {
			grid-template-columns: minmax(0, 1fr);
		}
	}
	.count {
		margin-left: 6px;
		color: var(--color-ink-3);
		font-family: var(--font-sans);
		font-size: 12px;
		font-weight: 400;
	}
	.rows {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 6px 16px;
	}
	.row {
		display: grid;
		grid-template-columns: 52px minmax(0, 1fr) auto;
		align-items: center;
		gap: 12px;
		height: 38px;
		padding: 0 10px 0 6px;
		border: 1px solid transparent;
		border-radius: var(--radius);
		background: var(--color-surface);
		text-align: left;
	}
	.row:hover {
		border-color: var(--color-seam-2);
	}
	.row[aria-pressed='true'] {
		border-color: var(--color-select);
	}
	.mk {
		display: grid;
		place-items: center;
		height: 26px;
		border-radius: var(--radius-sm);
		background: var(--cap);
		box-shadow: inset 0 -2px 0 var(--cap-edge), 0 0 0 1px var(--cap-edge);
		font-size: 11.5px;
		font-weight: 600;
	}
	.what {
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.kind {
		display: flex;
		align-items: center;
		gap: 6px;
		color: var(--color-ink-3);
		font-size: 12px;
		white-space: nowrap;
	}
	.empty,
	.note {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.5;
	}
	.insp,
	.edit {
		display: grid;
		gap: 14px;
	}
	.edit {
		min-width: 0;
		margin: 0;
		padding: 0;
		border: 0;
		transition: opacity var(--t-mid) var(--ease);
	}
	.edit:disabled {
		opacity: 0.45;
	}
	.head-row {
		display: flex;
		align-items: baseline;
		justify-content: space-between;
		gap: 8px;
	}
	.kname {
		margin: 0;
		font-family: var(--font-display);
		font-size: 22px;
		font-weight: 600;
	}
	.clear-btn {
		padding: 0;
		border: 0;
		background: none;
		color: var(--color-ink-3);
		font-size: 12px;
		text-decoration: underline;
		cursor: pointer;
	}
	.clear-btn:hover {
		color: var(--color-ink);
	}
	.now {
		display: grid;
		gap: 2px;
		margin: 0;
		font-size: 14px;
		font-weight: 600;
	}
	.now .label {
		font-weight: 500;
	}
	.slider-row {
		display: grid;
		grid-template-columns: minmax(0, 1fr) 72px;
		align-items: center;
		gap: 12px;
	}
	.mm-input {
		width: 72px;
		text-align: right;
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
