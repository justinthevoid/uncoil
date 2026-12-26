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
	import type { ActuationCapabilities, ActuationDump, ActuationWriteResult, Capabilities, Config, DeskDevice, FeatureCheck, KeyActuation, ProfileInfo } from '#lib/types.ts';

	type Scope = 'all' | 'per_key';
	let { config, deviceId }: { config: Config; deviceId: string } = $props();

	let desk = $state<DeskDevice[]>([]);
	let deskLoaded = $state(false);
	let caps = $state<Capabilities | null>(null);
	let lastActCaps = $state<ActuationCapabilities | null>(null);
	let profiles = $state<ProfileInfo | null>(null);
	let profileNeeded = $state(false);
	let dump = $state<ActuationDump | null>(null);
	let dumpVersion = $state(0);
	let hasLoaded = $state(false);
	let selectedProfile = $state<number | null>(null);
	let scope = $state<Scope>('all');
	let selectedIds = $state<Set<number>>(new Set());
	let loading = $state(false);
	let loadError = $state<string | null>(null);

	let draftTenths = $state(12);
	let picked = $state(false);
	let busy = $state(false);
	let outcome = $state<{ ok: boolean; text: string } | null>(null);
	let openConfirm = $state<'save' | 'restore' | null>(null);
	let loadToken = 0;
	let sessionToken = 0;
	let dumpFresh = $state(false);
	let profilesFresh = $state(false);
	let loadedFor = '';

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
	const actCaps = $derived(caps?.actuation ?? lastActCaps);
	const minTenths = $derived(actCaps?.min_tenths ?? 1);
	const maxTenths = $derived(actCaps?.max_tenths ?? 27);
	const stepTenths = $derived(actCaps?.step_tenths ?? 1);
	const isLocked = $derived(locked(caps, 'actuation'));
	const onchecks = (checks: FeatureCheck[]) => caps && (caps = { ...caps, checks });

	const formatNum = (t: number) => `${Math.floor(t / 10)}.${t % 10}`;
	const formatMm = (t: number) => `${formatNum(t)} mm`;
	const pluralKeys = (n: number) => `${n} ${n === 1 ? 'key' : 'keys'}`;

	async function load(id: string, profile: number | null): Promise<boolean> {
		const token = ++loadToken;
		loading = true;
		loadError = null;
		openConfirm = null;
		picked = false;
		dumpFresh = false;
		if (profile === null) profilesFresh = false;
		if (profile !== null && profile !== dump?.profile) {
			dump = null;
		}
		try {
			const c = caps?.id === id ? caps : await daemon<Capabilities>('capabilities', id);
			if (token !== loadToken) return false;
			caps = c;
			if (c.actuation) lastActCaps = c.actuation;
			let targetProfile = profile;
			if (targetProfile === null && c.features.includes('profiles')) {
				const pInfo = await daemon<ProfileInfo>('profile.list', id);
				if (token !== loadToken) return false;
				profiles = pInfo;
				if (pInfo.active !== null && pInfo.ids.includes(pInfo.active)) {
					targetProfile = pInfo.active;
				} else if (pInfo.ids.length === 1) {
					targetProfile = pInfo.ids[0];
				} else if (pInfo.ids.length > 1) {
					profileNeeded = true;
					profilesFresh = true;
					dumpFresh = false;
					selectedProfile = null;
					picked = false;
					openConfirm = null;
					loading = false;
					return false;
				} else {
					loadError = 'The keyboard did not report any onboard profiles.';
					loading = false;
					return false;
				}
				profilesFresh = true;
			} else if (targetProfile === null) {
				profilesFresh = true;
			}
			profileNeeded = false;
			const d = await daemon<ActuationDump>('actuation.dump', id, targetProfile !== null ? { profile: targetProfile } : {});
			if (token !== loadToken) return false;
			dump = d;
			dumpFresh = true;
			dumpVersion++;
			hasLoaded = true;
			selectedProfile = d.profile;
			const valid = new Set(d.keys.map((k) => k.key));
			const kept = new Set([...selectedIds].filter((k) => valid.has(k)));
			if (kept.size !== selectedIds.size) selectedIds = kept;
			return true;
		} catch (e) {
			if (token !== loadToken) return false;
			loadError = errorText(e);
			return false;
		} finally {
			if (token === loadToken) loading = false;
		}
	}

	const present = $derived(!!device);
	$effect(() => {
		const id = deviceId;
		if (id !== loadedFor) {
			loadedFor = id;
			loadToken++;
			sessionToken++;
			caps = null;
			lastActCaps = null;
			profiles = null;
			profileNeeded = false;
			dump = null;
			dumpFresh = false;
			profilesFresh = false;
			hasLoaded = false;
			selectedIds = new Set();
			selectedProfile = null;
			outcome = null;
			openConfirm = null;
			busy = false;
			loading = false;
		}
		if (present) {
			caps = null;
			dumpFresh = false;
			profilesFresh = false;
			openConfirm = null;
			untrack(() => load(id, null));
		} else {
			loadToken++;
			sessionToken++;
			caps = null;
			dumpFresh = false;
			profilesFresh = false;
			openConfirm = null;
			busy = false;
			loading = false;
		}
	});

	function switchProfile(p: number) {
		if (loading || busy || !Number.isFinite(p) || (p === dump?.profile && dumpFresh && !loadError)) return;
		selectedProfile = p;
		profileNeeded = false;
		outcome = null;
		picked = false;
		openConfirm = null;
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
		const span = Math.max(1, maxTenths - minTenths);
		for (const s of board?.shapes ?? []) {
			if (!s.is_key) continue;
			const id = keyByLed.get(s.name);
			const k = id !== undefined ? byId.get(id) : undefined;
			if (!k) {
				m.set(s.name, { fixed: true });
				continue;
			}
			const differs = k.press_tenths !== modeTenths;
			const tone = Math.min(1, Math.max(0, (k.press_tenths - minTenths) / span));
			m.set(s.name, {
				sub: formatNum(k.press_tenths),
				changed: differs,
				tone,
				label: `${legendFor(s.name) || 'Space'}: ${formatMm(k.press_tenths)}${differs ? ' (differs from most keys)' : ''}`
			});
		}
		return m;
	});

	function toggleKey(id: number) {
		if (loading || busy || !dumpFresh || profileNeeded || !present) return;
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
		openConfirm = null;
	}

	function selectOutlier(id: number) {
		if (loading || busy || !dumpFresh || profileNeeded || !present) return;
		scope = 'per_key';
		selectedIds = new Set([id]);
		outcome = null;
		openConfirm = null;
	}

	function changeScope(next: Scope) {
		if (loading || busy || !dumpFresh || profileNeeded || !present) return;
		scope = next;
		outcome = null;
		picked = false;
		openConfirm = null;
	}

	const targetRows = $derived(scope === 'all' ? rows : rows.filter((k) => selectedIds.has(k.key)));
	const targetValues = $derived([...new Set(targetRows.map((k) => k.press_tenths))].sort((a, b) => a - b));
	const targetReleaseValues = $derived([...new Set(targetRows.map((k) => k.release_tenths))].sort((a, b) => a - b));
	const isMixed = $derived(targetValues.length > 1);
	const isReleaseMixed = $derived(targetReleaseValues.length > 1);
	const scaleMaxTenths = $derived(Math.max(maxTenths, ...targetValues, ...targetReleaseValues));
	const TOP_Y = 18;
	const BOT_Y = 104;
	const travelY = (t: number) => TOP_Y + (Math.max(0, Math.min(scaleMaxTenths, t)) / Math.max(1, scaleMaxTenths)) * (BOT_Y - TOP_Y);
	const releaseLabel = $derived.by(() => {
		if (!targetReleaseValues.length) return '—';
		if (!isReleaseMixed) return formatMm(targetReleaseValues[0]);
		return `${formatNum(targetReleaseValues[0])}–${formatMm(targetReleaseValues[targetReleaseValues.length - 1])}`;
	});
	const pressRangeLabel = $derived.by(() => {
		if (!targetValues.length) return '—';
		if (!isMixed) return formatMm(targetValues[0]);
		return `${formatNum(targetValues[0])}–${formatMm(targetValues[targetValues.length - 1])}`;
	});
	const currentLabel = $derived.by(() => {
		if (!targetRows.length) return 'None selected';
		if (!isMixed) return formatMm(targetValues[0]);
		return `Mixed (${formatNum(targetValues[0])}–${formatMm(targetValues[targetValues.length - 1])})`;
	});

	const overCeiling = $derived(targetValues.some((v) => v > maxTenths));

	// Sync draft whenever the loaded dump or selection changes, clamped to the writable range.
	const selectionKey = $derived(`${dump?.profile ?? ''}|v${dumpVersion}|${scope}|${[...selectedIds].sort((a, b) => a - b).join(',')}`);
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

	function inputMm(e: Event) {
		const el = e.currentTarget as HTMLInputElement;
		const trimmed = el.value.trim();
		if (trimmed === '' || el.validity.badInput) return;
		if (!/^\d+\.\d$/.test(trimmed)) return;
		const v = Number(trimmed);
		if (Number.isFinite(v) && v >= minTenths / 10 && v <= maxTenths / 10) setDraftMm(v);
	}

	function commitMm(e: Event) {
		const el = e.currentTarget as HTMLInputElement;
		const trimmed = el.value.trim();
		if (trimmed !== '' && !el.validity.badInput) {
			const v = Number(trimmed);
			if (Number.isFinite(v)) setDraftMm(v);
		}
		el.value = (draftTenths / 10).toFixed(1);
	}

	const ambiguousRows = $derived(targetRows.filter((k) => k.ambiguous_original));
	const restorableRows = $derived(targetRows.filter((k) => k.has_original && !k.ambiguous_original));
	const dirty = $derived(targetRows.length > 0 && (!isMixed || picked) && targetRows.some((k) => k.press_tenths !== draftTenths));
	const diagramMode = $derived<'empty' | 'preview' | 'mixed' | 'stored'>(
		targetRows.length === 0 ? 'empty' : dirty ? 'preview' : isMixed ? 'mixed' : 'stored'
	);
	const diagramTag = $derived(
		diagramMode === 'empty'
			? 'No selection'
			: diagramMode === 'preview'
				? 'Preview'
				: diagramMode === 'mixed'
					? 'Stored range'
					: 'Stored'
	);

	const targetTitle = $derived.by(() => {
		if (scope === 'all') return `All ${rows.length} keys`;
		if (targetRows.length === 0) return 'No keys selected';
		if (targetRows.length === 1) return keyName(targetRows[0]);
		return `${targetRows.length} keys selected`;
	});

	const pinnedProfile = $derived<number | null>(dump?.profile ?? selectedProfile);
	const profileStatus = $derived(
		pinnedProfile === null
			? ''
			: dump?.active_profile === pinnedProfile
				? ' (active)'
				: dump && dump.active_profile !== null
					? ` (Profile ${dump.active_profile} is active)`
					: ''
	);
	const saveWarning = $derived.by(() => {
		const who = scope === 'all' ? `all ${rows.length} keys` : targetRows.length <= 4 ? targetRows.map(keyName).join(', ') : `${targetRows.length} selected keys`;
		return `Saves ${formatMm(draftTenths)} to ${who} on Profile ${pinnedProfile ?? '?'} in the keyboard's onboard memory. Restore original undoes keys changed by uncoil.`;
	});
	const restoreWarning = $derived.by(() => {
		const list = restorableRows
			.slice(0, 8)
			.map((k) => `${keyName(k)} (${k.original_press_tenths ? formatMm(k.original_press_tenths) : 'recorded'})`)
			.join(', ');
		const extra = restorableRows.length > 8 ? ` and ${restorableRows.length - 8} more` : '';
		return `Restores ${pluralKeys(restorableRows.length)} on Profile ${pinnedProfile ?? '?'} to their exact recorded original values: ${list}${extra}. Keys uncoil never changed stay untouched.`;
	});

	const saveSummary = $derived(
		pinnedProfile !== null ? `Profile ${pinnedProfile} · ${targetTitle} · ${currentLabel} → ${formatMm(draftTenths)}` : undefined
	);
	const restoreSummary = $derived(
		pinnedProfile !== null ? `Profile ${pinnedProfile} · ${pluralKeys(restorableRows.length)} · ${currentLabel} → Recorded original` : undefined
	);

	const profList = $derived(dumpFresh ? (dump?.profiles ?? profiles?.ids ?? []) : (profiles?.ids ?? dump?.profiles ?? []));
	const activeProf = $derived(
		dumpFresh
			? (dump?.active_profile ?? profiles?.active ?? null)
			: profiles
				? profiles.active
				: (dump?.active_profile ?? null)
	);

	async function sendWrite(cmd: 'actuation.set' | 'actuation.reset') {
		const isReset = cmd === 'actuation.reset';
		const submitRows = isReset ? restorableRows : targetRows;
		if (!dump || !dumpFresh || profileNeeded || !!loadError || !submitRows.length || !caps || !present) return;
		const id = deviceId;
		const tokenAtStart = loadToken;
		const sessionAtStart = sessionToken;
		const profile = dump.profile;
		const intendedTenths = draftTenths;
		busy = true;
		outcome = null;
		try {
			const sendAll = scope === 'all' && !(isReset && ambiguousRows.length > 0);
			const args: Record<string, unknown> = {
				profile,
				all: sendAll,
				keys: sendAll ? [] : submitRows.map((k) => `#${k.key}`),
				write: true
			};
			if (cmd === 'actuation.set') args.tenths = intendedTenths;
			const r = await daemon<ActuationWriteResult>(cmd, id, args);
			if (id !== deviceId || tokenAtStart !== loadToken) return;
			if (!r.verified || r.partial_error) {
				const refreshed = await load(id, profile);
				if (id !== deviceId || sessionAtStart !== sessionToken) return;
				const refreshNote = refreshed ? 'Refreshed from keyboard.' : `Refresh from keyboard failed${loadError ? ` (${loadError})` : ''}.`;
				outcome = {
					ok: false,
					text: `Incomplete write on Profile ${r.profile}: ${r.applied_keys.length} applied, ${r.unchanged_keys.length} unchanged, ${r.unknown_keys.length} unknown.${r.partial_error ? ` ${r.partial_error}` : ''} ${refreshNote}`
				};
				return;
			}
			const afterMap = new Map(r.after.map((k) => [k.key, k]));
			if (dump?.profile === profile) {
				dump = { ...dump, keys: dump.keys.map((k) => afterMap.get(k.key) ?? k) };
				dumpVersion++;
			}
			picked = false;
			if (r.unchanged) {
				outcome = { ok: true, text: 'Already set that way. Nothing written.' };
				return;
			}
			const appliedSet = new Set(r.applied_keys);
			const appliedAfter = r.after.filter((k) => appliedSet.has(k.key));
			const afterVals = [...new Set(appliedAfter.map((k) => k.press_tenths))].sort((a, b) => a - b);
			if (cmd === 'actuation.reset') {
				const skipNote = r.skipped_keys.length ? ` (${r.skipped_keys.length} untouched)` : '';
				const readBackNote =
					afterVals.length === 1
						? ` Read back ${formatMm(afterVals[0])}.`
						: afterVals.length > 1
							? ` Read back ${formatNum(afterVals[0])}–${formatMm(afterVals[afterVals.length - 1])}.`
							: '';
				outcome = { ok: true, text: `Restored ${pluralKeys(r.applied_keys.length)} on Profile ${r.profile}${skipNote}.${readBackNote}` };
			} else {
				const allMatch = appliedAfter.length === r.applied_keys.length && afterVals.length === 1 && afterVals[0] === intendedTenths;
				if (allMatch) {
					outcome = { ok: true, text: `Saved on Profile ${r.profile}. Read back ${formatMm(afterVals[0])} on ${pluralKeys(r.applied_keys.length)}.` };
				} else {
					const readBack =
						afterVals.length === 1
							? formatMm(afterVals[0])
							: afterVals.length > 1
								? `${formatNum(afterVals[0])}–${formatMm(afterVals[afterVals.length - 1])}`
								: 'no matching read-back values';
					outcome = { ok: false, text: `Requested ${formatMm(intendedTenths)} on Profile ${r.profile}, but ${pluralKeys(r.applied_keys.length)} read back ${readBack}.` };
				}
			}
		} catch (e) {
			if (id !== deviceId || tokenAtStart !== loadToken) return;
			const msg = errorText(e);
			const refreshed = await load(id, profile);
			if (id !== deviceId || sessionAtStart !== sessionToken) return;
			const refreshNote = refreshed ? 'Refreshed from keyboard before retrying.' : `Refresh from keyboard also failed${loadError ? ` (${loadError})` : ''}.`;
			outcome = { ok: false, text: `${msg} ${refreshNote}` };
		} finally {
			if (id === deviceId && sessionAtStart === sessionToken) busy = false;
		}
	}
</script>

{#if !pipe.loaded}
	<p class="loading">Connecting to the engine…</p>
{:else if pipe.unreachable || (!device && !hasLoaded)}
	<PipeUnavailable page="actuation" unreachable={pipe.unreachable} />
{:else}
	<Workspace
		title={pageTitle('actuation')}
		scope="device"
		badge={experimentalBadge(deviceId)}
		subtitle="Set how far keys travel before they register. Saved directly in the keyboard, per profile."
		panelLabel="Actuation settings"
	>
		{#snippet tools()}
			<div class="tool-row">
				{#if profList.length > 1}
					<label class="prof">
						<span class="sr-only">Onboard profile</span>
						<select class="input" value={selectedProfile === null ? '' : String(selectedProfile)} disabled={busy || loading || !present || !caps || !profilesFresh} onchange={(e) => switchProfile(Number(e.currentTarget.value))}>
							{#if selectedProfile === null}
								<option value="" disabled>Choose profile…</option>
							{/if}
							{#each profList as p (p)}
								<option value={String(p)}>Profile {p}{activeProf === p ? ' (active)' : ''}</option>
							{/each}
						</select>
					</label>
				{:else if profList.length === 1}
					<span class="prof-tag">Profile {profList[0]}{activeProf === profList[0] ? ' (active)' : ''}</span>
				{/if}
				<fieldset class="scope-set" disabled={loading || busy || !dumpFresh || profileNeeded || !present}>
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
				</fieldset>
			</div>
		{/snippet}

		<div class="map" aria-busy={loading}>
			{#if loadError}
				<p class="outcome bad" role="alert">{loadError}</p>
				<button type="button" class="btn-quiet" disabled={loading || busy || !present} onclick={() => load(deviceId, caps && profilesFresh ? selectedProfile : null)}>Retry</button>
			{:else if profileNeeded}
				<p class="note">The keyboard didn’t report which profile is active. Pick a profile above to view and edit actuation points.</p>
			{:else if board && actCaps && dump}
				<Keyboard
					device={board}
					caps={capMap}
					keepSub
					selectedKeys={scope === 'per_key' ? selectedShapeNames : undefined}
					onselect={(led) => keyByLed.has(led) && toggleKey(keyByLed.get(led)!)}
				/>
			{:else if deskLoaded && actCaps && dump}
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
								{#if differs}<span class="changed-dot" title="Differs from most keys" aria-hidden="true"></span>{/if}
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
							<span class="kind"><span class="changed-dot" aria-hidden="true"></span>Differs from most keys</span>
						</button>
					{/each}
				</div>
			{:else if rows.length && pinnedProfile !== null}
				<p class="empty">Every editable key on Profile {pinnedProfile} shares the same actuation point.</p>
			{/if}
		</section>

		{#snippet panel()}
			{#if profileNeeded}
				<p class="note">Pick a profile above first.</p>
			{:else}
			<div class="insp" in:fade={{ duration: ms(140) }}>
				<div class="head-row">
					<h2 class="kname">{targetTitle}</h2>
					{#if scope === 'per_key' && selectedIds.size > 0}
						<button
							type="button"
							class="clear-btn"
							disabled={loading || busy}
							onclick={() => {
								selectedIds = new Set();
								openConfirm = null;
							}}
						>
							Clear selection
						</button>
					{/if}
				</div>
				<p class="now"><span class="label">{pinnedProfile !== null ? `Current on Profile ${pinnedProfile}${profileStatus}` : 'Current'}</span>{currentLabel}</p>

				<CheckNotice {deviceId} {caps} features={['actuation']} {onchecks} compact />

				<div class="travel-card" role="region" aria-label="Switch travel thresholds">
					<div class="travel-head">
						<span class="label">Switch travel</span>
						<span class="travel-tag">{diagramTag}</span>
					</div>
					<div class="travel-body">
						<svg class="travel-svg" viewBox="0 0 94 120" width="94" height="120" aria-hidden="true">
							<!-- Housing silhouette -->
							<rect x="16" y="14" width="38" height="96" rx="4" fill="var(--color-surface)" stroke="var(--color-seam-2)" stroke-width="1" />
							<!-- Writable working range band -->
							<rect
								x="19"
								y={travelY(minTenths)}
								width="32"
								height={Math.max(2, travelY(maxTenths) - travelY(minTenths))}
								rx="2"
								fill="var(--color-surface-2)"
							/>
							<!-- Vertical travel rail -->
							<line x1="35" y1={TOP_Y} x2="35" y2={BOT_Y} stroke="var(--color-seam-2)" stroke-width="1" />
							<!-- Scale labels (top / bottom only so labels never overlap) -->
							<line x1="54" y1={TOP_Y} x2="58" y2={TOP_Y} stroke="var(--color-seam-2)" stroke-width="1" />
							<text x="65" y={TOP_Y + 3} class="travel-axis">0.0</text>
							<line x1="54" y1={BOT_Y} x2="58" y2={BOT_Y} stroke="var(--color-seam-2)" stroke-width="1" />
							<text x="65" y={BOT_Y + 3} class="travel-axis">{formatNum(scaleMaxTenths)}</text>
							<!-- Top cap bezel -->
							<line x1="14" y1="14" x2="56" y2="14" stroke="var(--color-ink-4)" stroke-width="1.5" stroke-linecap="round" />

							{#if targetRows.length > 0 && !isMixed}
								{@const py = travelY(targetValues[0])}
								<!-- Travel depression down to stored press point -->
								<rect x="27" y={TOP_Y} width="16" height={Math.max(2, py - TOP_Y)} fill="var(--color-surface-3)" />
								<!-- Switch stem cross-section -->
								<rect x="23" y="4" width="24" height="5" rx="1.5" fill="var(--color-ink-3)" />
								<rect x="32" y="9" width="6" height={Math.max(4, py - 9)} fill={dirty ? 'var(--color-ink-3)' : 'var(--color-ink-2)'} />
								{#if targetReleaseValues.length > 0}
									<line x1="16" y1={travelY(targetReleaseValues[0])} x2="54" y2={travelY(targetReleaseValues[0])} stroke="var(--color-ink-3)" stroke-width="1.25" stroke-dasharray="2.5 2" />
									{#if isReleaseMixed}
										<line x1="16" y1={travelY(targetReleaseValues[targetReleaseValues.length - 1])} x2="54" y2={travelY(targetReleaseValues[targetReleaseValues.length - 1])} stroke="var(--color-ink-3)" stroke-width="1.25" stroke-dasharray="2.5 2" />
									{/if}
								{/if}
								<line x1="14" y1={py} x2="56" y2={py} stroke="var(--color-ink)" stroke-width="2" />
								<circle cx="56" cy={py} r="2.5" fill="var(--color-ink)" />
							{:else if targetRows.length > 0 && isMixed}
								{@const yLo = travelY(targetValues[0])}
								{@const yHi = travelY(targetValues[targetValues.length - 1])}
								<!-- Switch stem parked at top for mixed selection -->
								<rect x="23" y="4" width="24" height="5" rx="1.5" fill="var(--color-ink-3)" />
								<rect x="32" y="9" width="6" height="9" fill="var(--color-ink-3)" />
								<!-- Stored press range band -->
								<rect
									x="24"
									y={yLo}
									width="22"
									height={Math.max(2, yHi - yLo)}
									rx="2"
									fill="var(--color-surface-3)"
									stroke="var(--color-ink-2)"
									stroke-width="1"
								/>
								<line x1="16" y1={yLo} x2="54" y2={yLo} stroke="var(--color-ink-2)" stroke-width="1.5" />
								<line x1="16" y1={yHi} x2="54" y2={yHi} stroke="var(--color-ink-2)" stroke-width="1.5" />
								{#if targetReleaseValues.length > 0}
									<line
										x1="16"
										y1={travelY(targetReleaseValues[0])}
										x2="23"
										y2={travelY(targetReleaseValues[0])}
										stroke="var(--color-ink-3)"
										stroke-width="1.25"
										stroke-dasharray="2 1.5"
									/>
									{#if isReleaseMixed}
										<line
											x1="16"
											y1={travelY(targetReleaseValues[targetReleaseValues.length - 1])}
											x2="23"
											y2={travelY(targetReleaseValues[targetReleaseValues.length - 1])}
											stroke="var(--color-ink-3)"
											stroke-width="1.25"
											stroke-dasharray="2 1.5"
										/>
									{/if}
								{/if}
							{:else}
								<rect x="23" y="4" width="24" height="5" rx="1.5" fill="var(--color-ink-4)" />
								<rect x="32" y="9" width="6" height="9" fill="var(--color-ink-4)" />
							{/if}

							{#if dirty}
								{@const dy = travelY(draftTenths)}
								<line x1="13" y1={dy} x2="58" y2={dy} stroke="var(--color-ink)" stroke-width="1.5" stroke-dasharray="3 2" />
								<polygon
									points="{58},{dy - 3.5} {61.5},{dy} {58},{dy + 3.5} {54.5},{dy}"
									fill="var(--color-surface)"
									stroke="var(--color-ink)"
									stroke-width="1.5"
								/>
							{/if}
						</svg>
						<dl class="travel-stats">
							<div>
								<dt>Press</dt>
								<dd class="num">
									{#if targetRows.length === 0}
										—
									{:else if dirty}
										{pressRangeLabel} → {formatMm(draftTenths)}
									{:else}
										{pressRangeLabel}
									{/if}
								</dd>
							</div>
							<div>
								<dt>{dirty ? 'Stored release' : 'Release'}</dt>
								<dd class="num">{releaseLabel}</dd>
							</div>
							<div>
								<dt>Range</dt>
								<dd class="num">{formatNum(minTenths)}–{formatMm(maxTenths)}</dd>
							</div>
						</dl>
					</div>
					<p class="travel-note">Stored thresholds · not live travel</p>
				</div>

				{#if scope === 'per_key' && targetRows.length === 0}
					<p class="note">Click keys on the diagram (or press Space/Enter) to select one or more keys.</p>
				{/if}

				<fieldset class="edit" disabled={isLocked || loading || busy || !dumpFresh || profileNeeded || !!loadError || !caps || !present || targetRows.length === 0}>
					<div class="slider-row">
						<div class="sl">
							<Slider
								label="Actuation point"
								min={minTenths / 10}
								max={maxTenths / 10}
								step={stepTenths / 10}
								format={(v) => `${v.toFixed(1)} mm`}
								ends={['Earlier', 'Deeper']}
								disabled={isLocked || loading || busy || !dumpFresh || profileNeeded || !!loadError || !caps || !present || targetRows.length === 0}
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
							oninput={inputMm}
							onchange={commitMm}
							onblur={commitMm}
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
					<p class="note">Automatic restore skips {pluralKeys(ambiguousRows.length)} because an earlier write ended ambiguously.</p>
				{/if}

				<div class="actions">
					<WriteButton
						label="Save to keyboard"
						summary={saveSummary}
						warning={saveWarning}
						snapshotKey="{deviceId}|p{pinnedProfile ?? ''}|{scope}|{[...selectedIds].sort((a, b) => a - b).join(',')}|set|{draftTenths}|{currentLabel}"
						isOpen={openConfirm === 'save'}
						onopenchange={(open) => (openConfirm = open ? 'save' : openConfirm === 'save' ? null : openConfirm)}
						disabled={!dirty || isLocked || loading || !dump || !dumpFresh || profileNeeded || !!loadError || !caps || !present}
						{busy}
						onconfirm={() => sendWrite('actuation.set')}
					/>
					<WriteButton
						quiet
						label="Restore original"
						summary={restoreSummary}
						warning={restoreWarning}
						snapshotKey="{deviceId}|p{pinnedProfile ?? ''}|{scope}|{[...selectedIds].sort((a, b) => a - b).join(',')}|reset|{restorableRows.map((k) => `${k.key}:${k.press_tenths}`).join(',')}"
						isOpen={openConfirm === 'restore'}
						onopenchange={(open) => (openConfirm = open ? 'restore' : openConfirm === 'restore' ? null : openConfirm)}
						disabled={restorableRows.length === 0 || isLocked || loading || !dump || !dumpFresh || profileNeeded || !!loadError || !caps || !present}
						{busy}
						onconfirm={() => sendWrite('actuation.reset')}
					/>
				</div>

				{#if outcome}
					<p class="outcome" class:bad={!outcome.ok} role="status" in:fade={{ duration: ms(160) }}>{outcome.text}</p>
				{/if}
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
	.tool-row {
		display: flex;
		align-items: center;
		gap: 10px;
	}
	.prof select {
		height: 32px;
		padding: 0 10px;
	}
	.prof-tag {
		color: var(--color-ink-3);
		font-size: 12px;
		white-space: nowrap;
	}
	.scope-set {
		min-width: 0;
		margin: 0;
		padding: 0;
		border: 0;
	}
	.scope-set:disabled {
		opacity: 0.45;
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
	.keylist button:hover {
		border-color: var(--color-seam-2);
	}
	.keylist button:active {
		background: var(--color-surface-2);
		border-color: var(--color-ink-3);
	}
	.keylist button[aria-selected='true'] {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	.keylist button:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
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
	.row:active {
		background: var(--color-surface-2);
		border-color: var(--color-ink-3);
	}
	.row[aria-pressed='true'] {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	.row:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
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
	.changed-dot {
		display: inline-block;
		width: 8px;
		height: 8px;
		border-radius: 50%;
		background: var(--color-changed);
		flex: none;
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
	.clear-btn:hover:not(:disabled) {
		color: var(--color-ink);
	}
	.clear-btn:disabled {
		opacity: 0.45;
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
	.travel-card {
		display: grid;
		gap: 8px;
		padding: 12px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-surface);
	}
	.travel-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
	}
	.travel-tag {
		padding: 1px 6px;
		border: var(--hair);
		border-radius: var(--radius-sm);
		color: var(--color-ink-3);
		font-size: 11px;
		font-weight: 500;
		white-space: nowrap;
	}
	.travel-body {
		display: grid;
		grid-template-columns: 88px minmax(0, 1fr);
		align-items: center;
		gap: 12px;
	}
	.travel-svg {
		display: block;
		flex: none;
	}
	.travel-axis {
		fill: var(--color-ink-3);
		font-family: var(--font-sans);
		font-size: 9px;
		font-variant-numeric: tabular-nums;
	}
	.travel-stats {
		display: grid;
		gap: 8px;
		margin: 0;
	}
	.travel-stats > div {
		display: grid;
		gap: 1px;
	}
	.travel-stats dt {
		color: var(--color-ink-3);
		font-size: 11px;
		font-weight: 500;
	}
	.travel-stats dd {
		margin: 0;
		color: var(--color-ink);
		font-size: 12.5px;
		font-weight: 600;
	}
	.travel-note {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 11px;
	}
</style>
