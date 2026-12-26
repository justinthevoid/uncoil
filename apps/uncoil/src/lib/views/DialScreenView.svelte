<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { fade } from 'svelte/transition';
	import Workspace from '#lib/components/Workspace.svelte';
	import { pageTitle } from '#lib/pages.ts';
	import OptionList from '#lib/components/OptionList.svelte';
	import Slider from '#lib/components/Slider.svelte';
	import WriteReviewDrawer, { type StagedWriteItem, type StagedWriteOutcome } from '#lib/components/WriteReviewDrawer.svelte';
	import PipeUnavailable from '#lib/components/PipeUnavailable.svelte';
	import CheckNotice from '#lib/components/CheckNotice.svelte';
	import { daemon } from '#lib/api.ts';
	import { pipe, loadDevices, errorText, shortName } from '#lib/daemon.svelte.ts';
	import { locked } from '#lib/checks.ts';
	import { DIAL_MODES } from '#lib/keys.ts';
	import { KEYBOARD_ART } from '#lib/art/keyboards.ts';
	import { ms } from '#lib/motion.ts';
	import type { Capabilities, DialState, Feature, FeatureCheck, OledState, ProfileInfo, WriteResult } from '#lib/types.ts';

	let { deviceId }: { deviceId: string } = $props();

	onMount(() => {
		if (!pipe.loaded) loadDevices();
	});
	const device = $derived(pipe.devices.find((d) => d.id === deviceId) ?? null);
	const present = $derived(!!device);

	// Experimental devices (and unconfirmed features): saving stays off until the read-only check passes.
	let caps = $state<Capabilities | null>(null);
	let lastFeatures = $state<Feature[]>([]);
	let lastDialModes = $state<string[]>([]);
	let lastDeviceName = $state('');
	const features = $derived(device?.features ?? caps?.features ?? lastFeatures);
	const hasDial = $derived(features.includes('dial'));
	const hasOled = $derived(features.includes('oled'));
	const deviceLabel = $derived(shortName(device?.name ?? caps?.name ?? lastDeviceName) || 'keyboard');
	let profiles = $state<ProfileInfo | null>(null);
	let selectedProfile = $state<number | null>(null);
	let profileNeeded = $state(false);
	let loadedProfile = $state<number | null>(null);
	let hasLoaded = $state(false);
	let dialFresh = $state(false);
	let oledFresh = $state(false);
	let profilesFresh = $state(false);
	let dial = $state<DialState | null>(null);
	let dialChoice = $state<string | null>(null);
	let dialLoading = $state(false);
	let dialError = $state<string | null>(null);
	let oled = $state<OledState | null>(null);
	let oledBright = $state(100);
	let oledError = $state<string | null>(null);
	let saving = $state(false);
	let batchResults = $state<StagedWriteOutcome[] | null>(null);
	let loadToken = 0;
	let dialToken = 0;
	let loadedFor = '';

	const dialModeLabel = (m: string | null | undefined) => (m ? (DIAL_MODES[m] ?? m) : 'Unknown');
	const dialLocked = $derived(locked(caps, 'dial'));
	const oledLocked = $derived(locked(caps, 'oled'));
	const gated = $derived((['dial', 'oled'] as Feature[]).filter((f) => features.includes(f)));
	const onchecks = (checks: FeatureCheck[]) => caps && (caps = { ...caps, checks });
	const dialModes = $derived(caps?.dial_modes ?? lastDialModes);

	const DIAL_KNURLS = Array.from({ length: 18 }, (_, i) => {
		const a = (i / 18) * Math.PI * 2;
		return {
			x1: 36 + Math.cos(a) * 14.5,
			y1: 34 + Math.sin(a) * 14.5,
			x2: 36 + Math.cos(a) * 17.5,
			y2: 34 + Math.sin(a) * 17.5
		};
	});

	async function loadDial(id: string, profile: number) {
		const token = ++dialToken;
		const switchingProfile = loadedProfile !== profile;
		dialLoading = true;
		dialError = null;
		dialFresh = false;
		if (switchingProfile) {
			dial = null;
			dialChoice = null;
			loadedProfile = null;
		}
		try {
			const s = await daemon<DialState>('dial.get', id, { profile });
			if (token !== dialToken || id !== deviceId) return;
			dial = s;
			dialChoice = s.mode;
			loadedProfile = profile;
			dialFresh = true;
			hasLoaded = true;
		} catch (e) {
			if (token !== dialToken || id !== deviceId) return;
			dialError = errorText(e);
		} finally {
			if (token === dialToken) dialLoading = false;
		}
	}

	async function initDevice(id: string, wantDial: boolean, wantOled: boolean) {
		const token = ++loadToken;
		dialToken++;
		caps = null;
		dialFresh = false;
		oledFresh = false;
		profilesFresh = false;
		profileNeeded = false;
		dialLoading = false;
		dialError = null;
		oledError = null;

		try {
			const [c, o] = await Promise.all([
				daemon<Capabilities>('capabilities', id),
				wantOled
					? daemon<OledState>('oled.get', id).catch((e) => {
							if (token === loadToken) oledError = errorText(e);
							return null;
						})
					: Promise.resolve(null)
			]);
			if (token !== loadToken) return;
			caps = c;
			lastFeatures = [...c.features];
			lastDialModes = [...c.dial_modes];
			lastDeviceName = c.name;
			if (o) {
				oled = o;
				oledFresh = true;
				if (o.brightness !== null) oledBright = o.brightness;
				hasLoaded = true;
			}
			if (!wantDial) return;

			let p: number;
			if (c.features.includes('profiles')) {
				const pInfo = await daemon<ProfileInfo>('profile.list', id);
				if (token !== loadToken) return;
				profiles = pInfo;
				if (pInfo.active !== null && pInfo.ids.includes(pInfo.active)) {
					p = pInfo.active;
				} else if (pInfo.ids.length === 1) {
					p = pInfo.ids[0];
				} else if (pInfo.ids.length > 1) {
					selectedProfile = null;
					profilesFresh = true;
					profileNeeded = true;
					return;
				} else {
					dialError = 'The keyboard did not report any onboard profiles.';
					return;
				}
				profilesFresh = true;
			} else {
				profilesFresh = true;
				p = 1;
			}
			selectedProfile = p;
			if (token !== loadToken) return;
			await loadDial(id, p);
		} catch (e) {
			if (token !== loadToken) return;
			const msg = errorText(e);
			if (wantDial) dialError = msg;
			if (wantOled) oledError = msg;
		}
	}

	$effect(() => {
		const id = deviceId;
		const d = hasDial;
		const o = hasOled;
		if (id !== loadedFor) {
			loadedFor = id;
			loadToken++;
			dialToken++;
			caps = null;
			lastFeatures = [];
			lastDialModes = [];
			lastDeviceName = '';
			profiles = null;
			selectedProfile = null;
			loadedProfile = null;
			hasLoaded = false;
			dialFresh = false;
			oledFresh = false;
			profilesFresh = false;
			profileNeeded = false;
			dial = null;
			dialChoice = null;
			dialLoading = false;
			dialError = null;
			oled = null;
			oledError = null;
			batchResults = null;
			saving = false;
		}
		if (present) {
			const dev = untrack(() => device);
			if (dev) {
				lastFeatures = [...dev.features];
				lastDeviceName = dev.name;
			}
			untrack(() => initDevice(id, d, o));
		} else {
			loadToken++;
			dialToken++;
			caps = null;
			dialFresh = false;
			oledFresh = false;
			profilesFresh = false;
			batchResults = null;
			if (dial) dialChoice = dial.mode;
			if (oled && oled.brightness !== null) oledBright = oled.brightness;
			dialLoading = false;
			saving = false;
		}
	});

	function switchProfile(p: number) {
		if (!Number.isFinite(p) || saving || (p === selectedProfile && dialFresh && !dialError)) return;
		selectedProfile = p;
		profileNeeded = false;
		batchResults = null;
		loadDial(deviceId, p);
	}

	const dialReady = $derived(!!dial && dialFresh && !profileNeeded && selectedProfile !== null && loadedProfile === selectedProfile && !dialLoading && !dialError);
	const dialDirty = $derived(hasDial && dialReady && !!dialChoice && dialChoice !== dial?.mode);
	const oledReady = $derived(hasOled && !!oled && oledFresh && oled.brightness !== null && !oledError);
	const oledDirty = $derived(oledReady && Math.round(oledBright) !== oled!.brightness);

	function discardDial() {
		if (dial) dialChoice = dial.mode;
	}
	function discardOled() {
		if (oled && oled.brightness !== null) oledBright = oled.brightness;
	}
	function discardAll() {
		discardDial();
		discardOled();
	}

	const stagedItems = $derived.by((): StagedWriteItem[] => {
		const out: StagedWriteItem[] = [];
		if (dialDirty && selectedProfile !== null && dialChoice) {
			out.push({
				id: 'dial',
				label: `Profile ${selectedProfile} · Dial mode`,
				before: dialModeLabel(dial?.mode),
				after: dialModeLabel(dialChoice)
			});
		}
		if (oledDirty && oled) {
			out.push({
				id: 'oled',
				label: 'Screen brightness',
				before: `${oled.brightness ?? '?'}%`,
				after: `${Math.round(oledBright)}%`
			});
		}
		return out;
	});

	const drawerDisabled = $derived(
		!present || !caps || saving || (dialDirty && dialLocked) || (oledDirty && oledLocked)
	);
	const drawerWarning = $derived(
		`Writes ${stagedItems.length} ${stagedItems.length === 1 ? 'setting' : 'settings'} sequentially to the keyboard's onboard memory, so they work without uncoil. Change them back and save again to undo.`
	);
	const drawerSnapshotKey = $derived(
		`${deviceId}|${stagedItems.map((it) => `${it.id}:${it.before}->${it.after}`).join('|')}`
	);

	function removeStagedItem(id: string) {
		if (id === 'dial') discardDial();
		else if (id === 'oled') discardOled();
	}

	async function saveAll() {
		if (!present || !caps || saving || stagedItems.length === 0) return;
		const id = deviceId;
		const tokenAtStart = loadToken;
		const dialTokenAtStart = dialToken;
		const willWriteDial = dialDirty && selectedProfile !== null && !!dialChoice && !dialLocked;
		const willWriteOled = oledDirty && oledReady && !oledLocked;
		const profile = selectedProfile;
		const requestedDial = willWriteDial ? dialChoice : null;
		const requestedOled = willWriteOled ? Math.round(oledBright) : null;
		const outcomes: StagedWriteOutcome[] = [];

		saving = true;
		batchResults = null;
		try {
			if (requestedDial && profile !== null) {
				const label = `Profile ${profile} · Dial mode`;
				try {
					const r = await daemon<WriteResult<DialState>>('dial.set', id, { mode: requestedDial, profile, write: true });
					if (id !== deviceId || tokenAtStart !== loadToken || dialTokenAtStart !== dialToken || profile !== selectedProfile) return;
					dial = r.after;
					if (r.unchanged) {
						dialChoice = r.after.mode;
						outcomes.push({ id: 'dial', label, status: 'unchanged', detail: `Already set to ${dialModeLabel(r.after.mode)}.` });
					} else if (r.verified) {
						dialChoice = r.after.mode;
						outcomes.push({ id: 'dial', label, status: 'verified', detail: `Saved on Profile ${profile}. Reads back ${dialModeLabel(r.after.mode)}.` });
					} else {
						outcomes.push({
							id: 'dial',
							label,
							status: 'mismatch',
							detail: `Requested ${dialModeLabel(requestedDial)} on Profile ${profile}, but reads back ${dialModeLabel(r.after.mode)}.`
						});
					}
				} catch (e) {
					if (id !== deviceId || tokenAtStart !== loadToken || dialTokenAtStart !== dialToken || profile !== selectedProfile) return;
					outcomes.push({ id: 'dial', label, status: 'failed', detail: errorText(e) });
				}
			}

			if (requestedOled !== null) {
				const label = 'Screen brightness';
				try {
					const r = await daemon<WriteResult<number>>('oled.set', id, { brightness: requestedOled, write: true });
					if (id !== deviceId || tokenAtStart !== loadToken) return;
					if (oled) oled = { ...oled, brightness: r.after };
					if (r.unchanged) {
						oledBright = r.after;
						outcomes.push({ id: 'oled', label, status: 'unchanged', detail: `Already set to ${r.after}%.` });
					} else if (r.verified) {
						oledBright = r.after;
						outcomes.push({ id: 'oled', label, status: 'verified', detail: `Saved. Reads back ${r.after}%.` });
					} else {
						outcomes.push({
							id: 'oled',
							label,
							status: 'mismatch',
							detail: `Requested ${requestedOled}%, but reads back ${r.after}%.`
						});
					}
				} catch (e) {
					if (id !== deviceId || tokenAtStart !== loadToken) return;
					outcomes.push({ id: 'oled', label, status: 'failed', detail: errorText(e) });
				}
			}

			if (id !== deviceId || tokenAtStart !== loadToken) return;
			batchResults = outcomes;
		} finally {
			if (id === deviceId && tokenAtStart === loadToken) saving = false;
		}
	}

	const lower = (s: string | null) => (s ? s.toLowerCase().replace(/_/g, ' ').replace(/^\w/, (c) => c.toUpperCase()) : '—');
	const barWidth = $derived(!oled || oled.brightness === null ? 0 : Math.max(0, Math.min(44, (Math.round(oledBright) / 100) * 44)));
	const rightCorner = $derived(Boolean(KEYBOARD_ART[deviceId]?.sideDial || (KEYBOARD_ART[deviceId]?.oled && hasOled)));
</script>

{#if !pipe.loaded}
	<p class="loading">Connecting to the engine…</p>
{:else if pipe.unreachable || (!device && !hasLoaded)}
	<PipeUnavailable page="dial" unreachable={pipe.unreachable} />
{:else}
	<Workspace title={pageTitle('dial')} scope="device" subtitle="Saved in the keyboard, so they work without uncoil.">
		{#snippet tools()}
			{#if hasDial && profiles && profiles.ids.length > 1}
				<label class="prof">
					<span class="sr-only">Onboard profile</span>
					<select
						class="input"
						value={selectedProfile === null ? '' : String(selectedProfile)}
						disabled={saving || dialLoading || !present || !caps || !profilesFresh}
						onchange={(e) => switchProfile(Number(e.currentTarget.value))}
					>
						{#if selectedProfile === null}
							<option value="" disabled>Choose profile…</option>
						{/if}
						{#each profiles.ids as p (p)}
							<option value={String(p)}>Profile {p}{profiles.active === p ? ' (active)' : ''}</option>
						{/each}
					</select>
				</label>
			{:else if hasDial && profiles && profiles.ids.length === 1}
				<span class="prof-tag">Profile {profiles.ids[0]}{profiles.active === profiles.ids[0] ? ' (active)' : ''}</span>
			{/if}
		{/snippet}

		<CheckNotice {deviceId} {caps} features={gated} {onchecks} />
		{#if hasDial || hasOled}
			<section class="callout-card" aria-label="Command dial and screen location">
				<svg class="corner-svg" viewBox="0 0 220 84" width="220" height="84" aria-hidden="true">
					{#if rightCorner}
						<!-- Top-right keyboard case cutaway (e.g., side dial + OLED right of F12) -->
						<path d="M8 78 L8 8 L194 8 Q204 8 204 18 L204 78" fill="var(--case)" stroke="var(--case-edge)" stroke-width="1.25" />
						<!-- Recessed key plate and subtle keycap row -->
						<rect x="16" y="54" width="180" height="24" rx="3" fill="var(--plate)" />
						<rect x="20" y="58" width="28" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<rect x="52" y="58" width="24" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<rect x="80" y="58" width="24" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<rect x="108" y="58" width="24" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<rect x="136" y="58" width="24" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<rect x="164" y="58" width="28" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<!-- Recessed OLED screen on top-right -->
						{#if hasOled}
							{#if oledDirty}
								<rect x="133" y="18" width="60" height="30" rx="4.5" fill="none" stroke="var(--color-changed)" stroke-width="1.25" stroke-dasharray="3 2" />
							{/if}
							<rect x="136" y="21" width="54" height="24" rx="3" fill="#1a1816" stroke="var(--case-edge)" stroke-width="1" />
							<rect x="141" y="30" width="44" height="6" rx="2" fill="rgb(255 255 255 / 0.14)" />
							<rect x="141" y="30" width={barWidth} height="6" rx="2" fill="rgb(238 234 228 / 0.88)" />
							<line x1="136" y1="33" x2="116" y2="33" stroke="var(--color-seam-2)" stroke-width="1" />
							<text x="111" y="36" text-anchor="end" class="callout-label">OLED</text>
						{/if}
						<!-- Side command dial protruding from the right edge -->
						{#if hasDial}
							{#if dialDirty}
								<rect x="202" y="18" width="13" height="30" rx="3" fill="none" stroke="var(--color-changed)" stroke-width="1.25" stroke-dasharray="3 2" />
							{/if}
							<rect x="204" y="21" width="9" height="24" rx="2" fill="var(--cap-skirt)" stroke="var(--case-edge)" stroke-width="1" />
							<line x1="206" y1="26" x2="212" y2="26" stroke="var(--seam-line)" stroke-width="1" stroke-linecap="round" />
							<line x1="206" y1="30" x2="212" y2="30" stroke="var(--seam-line)" stroke-width="1" stroke-linecap="round" />
							<line x1="206" y1="34" x2="212" y2="34" stroke="var(--seam-line)" stroke-width="1" stroke-linecap="round" />
							<line x1="206" y1="38" x2="212" y2="38" stroke="var(--seam-line)" stroke-width="1" stroke-linecap="round" />
							<circle cx="208.5" cy="24" r="1.3" fill={dialDirty ? 'var(--color-changed)' : 'var(--color-ink-3)'} />
						{/if}
					{:else}
						<!-- Top-left keyboard case cutaway -->
						<path d="M8 78 L8 18 Q8 8 18 8 L212 8 L212 78" fill="var(--case)" stroke="var(--case-edge)" stroke-width="1.25" />
						<!-- Recessed key plate and subtle keycap row -->
						<rect x="20" y="54" width="180" height="24" rx="3" fill="var(--plate)" />
						<rect x="24" y="58" width="24" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<rect x="52" y="58" width="24" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<rect x="80" y="58" width="24" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<rect x="108" y="58" width="24" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<rect x="136" y="58" width="24" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<rect x="164" y="58" width="32" height="18" rx="3" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
						<!-- Command dial (top-left) -->
						{#if hasDial}
							{#if dialDirty}
								<circle cx="36" cy="34" r="20.5" fill="none" stroke="var(--color-changed)" stroke-width="1.25" stroke-dasharray="3 2" />
							{/if}
							<circle cx="36" cy="34" r="17" fill="var(--cap-skirt)" stroke="var(--case-edge)" stroke-width="1" />
							{#each DIAL_KNURLS as k, i (i)}
								<line x1={k.x1} y1={k.y1} x2={k.x2} y2={k.y2} stroke="var(--seam-line)" stroke-width="1" stroke-linecap="round" />
							{/each}
							<circle cx="36" cy="34" r="12.5" fill="var(--cap)" stroke="var(--cap-edge)" stroke-width="1" />
							<circle cx="36" cy="25.5" r="1.8" fill={dialDirty ? 'var(--color-changed)' : 'var(--color-ink-3)'} />
						{/if}
						<!-- Recessed OLED screen beside the dial -->
						{#if hasOled}
							{#if oledDirty}
								<rect x="63" y="18" width="60" height="30" rx="4.5" fill="none" stroke="var(--color-changed)" stroke-width="1.25" stroke-dasharray="3 2" />
							{/if}
							<rect x="66" y="21" width="54" height="24" rx="3" fill="#1a1816" stroke="var(--case-edge)" stroke-width="1" />
							<rect x="71" y="30" width="44" height="6" rx="2" fill="rgb(255 255 255 / 0.14)" />
							<rect x="71" y="30" width={barWidth} height="6" rx="2" fill="rgb(238 234 228 / 0.88)" />
						{/if}
						<!-- Callout leaders -->
						{#if hasDial}
							<line x1="19" y1="34" x2="12" y2="34" stroke="var(--color-seam-2)" stroke-width="1" />
						{/if}
						{#if hasOled}
							<line x1="120" y1="33" x2="140" y2="33" stroke="var(--color-seam-2)" stroke-width="1" />
							<text x="145" y="36" class="callout-label">OLED</text>
						{/if}
					{/if}
				</svg>
				<div class="callout-copy">
					<p class="callout-title">{rightCorner ? 'Top-right control corner' : 'Top-left control corner'}</p>
					<dl class="callout-stats">
						{#if hasDial}
							<div>
								<dt>Command dial</dt>
								<dd>
									{#if dialDirty}
										<span>{dialModeLabel(dial?.mode)} → {dialModeLabel(dialChoice)}</span>
										<span class="callout-tag">Preview</span>
									{:else}
										<span>{dial ? dialModeLabel(dial.mode) : 'Reading…'}</span>
									{/if}
								</dd>
							</div>
						{/if}
						{#if hasOled}
							<div>
								<dt>OLED screen</dt>
								<dd class="num">
									{#if oledDirty}
										<span>{oled?.brightness ?? '?'}% → {Math.round(oledBright)}%</span>
										<span class="callout-tag">Preview</span>
									{:else}
										<span>{oled ? (oled.brightness !== null ? `${oled.brightness}% brightness` : 'Brightness unavailable') : 'Reading…'}</span>
									{/if}
								</dd>
							</div>
						{/if}
					</dl>
				</div>
			</section>
		{/if}
		<div class="grid">
			{#if hasDial}
				<section class="card" aria-labelledby="dial-title">
					<h2 id="dial-title" class="section-title">Dial</h2>
					{#if profileNeeded}
						<p class="note">The keyboard didn’t report which profile is active. Pick a profile above to view and edit the dial.</p>
					{:else}
						<p class="note">
							What turning the dial does.{#if selectedProfile !== null} Editing Profile {selectedProfile}{profiles?.active === selectedProfile ? ' (active)' : profiles?.active != null ? ` (Profile ${profiles.active} is active)` : ''}.{/if}
						</p>
						<fieldset class="card-edit" disabled={dialLocked || !dialReady || saving || !caps || !present}>
							<OptionList
								label="Dial mode"
								options={dialModes.map((m) => ({ value: m, label: DIAL_MODES[m] ?? m, note: m === 'VOLUME' ? 'Tested' : undefined }))}
								value={dialChoice}
								current={dial?.mode ?? null}
								onchange={(v) => (dialChoice = v)}
							/>
						</fieldset>
						<p class="note">Volume is tested. The others are sent exactly as Synapse sends them; whether the keyboard acts on them without Synapse hasn't been checked yet.</p>
						{#if dialDirty && selectedProfile !== null}
							<div class="diff-row" in:fade={{ duration: ms(140) }}>
								<div class="diff-info">
									<span class="changed-dot" aria-hidden="true"></span>
									<span>Profile {selectedProfile} · {dialModeLabel(dial?.mode)} → {dialModeLabel(dialChoice)}</span>
								</div>
								<button type="button" class="btn-quiet diff-discard" disabled={saving} onclick={discardDial}>Discard</button>
							</div>
						{/if}
					{/if}
					{#if dialError}
						<p class="outcome bad" role="alert">{dialError}</p>
						<button type="button" class="btn-quiet" disabled={dialLoading || saving || !present} onclick={() => (caps && profilesFresh && selectedProfile !== null ? loadDial(deviceId, selectedProfile) : initDevice(deviceId, hasDial, hasOled))}>Retry</button>
					{/if}
				</section>
			{/if}
			{#if hasOled}
				<section class="card" aria-labelledby="oled-title">
					<h2 id="oled-title" class="section-title">Screen</h2>
					<p class="note">The keyboard's small display.</p>
					<Slider label="Brightness" min={0} max={100} bind:value={oledBright} format={(v) => `${Math.round(v)}%`} disabled={oledLocked || saving || !oledReady || !caps || !present} />
					{#if oled && oled.brightness === null}
						<p class="note">Screen brightness couldn’t be read from the keyboard, so it can’t be changed right now.</p>
					{/if}
					{#if oledDirty && oled}
						<div class="diff-row" in:fade={{ duration: ms(140) }}>
							<div class="diff-info">
								<span class="changed-dot" aria-hidden="true"></span>
								<span>{oled.brightness ?? '?'}% → {Math.round(oledBright)}%</span>
							</div>
							<button type="button" class="btn-quiet diff-discard" disabled={saving} onclick={discardOled}>Discard</button>
						</div>
					{/if}
					{#if oledError}<p class="outcome bad" role="alert">{oledError}</p>{/if}
					{#if oled}
						<dl class="readout">
							<div><dt>Dims after</dt><dd class="num">{oled.time_to_dim_minutes ?? '—'} min</dd></div>
							<div><dt>Home screen</dt><dd>{lower(oled.home_screen)}</dd></div>
							<div><dt>Shows</dt><dd>{lower(oled.active_item)}</dd></div>
							<div><dt>Low power mode</dt><dd>{oled.low_power_mode == null ? '—' : oled.low_power_mode ? 'On' : 'Off'}</dd></div>
						</dl>
						<p class="note">Only brightness can be changed so far; the rest is read from the keyboard.</p>
					{/if}
				</section>
			{/if}
			{#if !hasDial && !hasOled}
				<p class="note">This device has no dial or screen.</p>
			{/if}
		</div>
		{#if hasDial || hasOled}
			<div class="drawer-wrap">
				<WriteReviewDrawer
					deviceName={deviceLabel}
					items={stagedItems}
					warning={drawerWarning}
					snapshotKey={drawerSnapshotKey}
					disabled={drawerDisabled}
					busy={saving}
					results={batchResults}
					onremove={removeStagedItem}
					ondiscard={discardAll}
					onconfirm={saveAll}
					ondismissresults={() => (batchResults = null)}
				/>
			</div>
		{/if}
	</Workspace>
{/if}

<style>
	.loading {
		margin: 24px 28px;
		color: var(--color-ink-3);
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
	.callout-card {
		display: grid;
		grid-template-columns: 220px minmax(0, 1fr);
		align-items: center;
		gap: 18px;
		max-width: 980px;
		padding: 14px 18px;
		border: var(--hair);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
	}
	.corner-svg {
		display: block;
		flex: none;
	}
	.callout-label {
		fill: var(--color-ink-3);
		font-family: var(--font-sans);
		font-size: 10px;
		font-weight: 500;
	}
	.callout-copy {
		display: grid;
		gap: 8px;
		min-width: 0;
	}
	.callout-title {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		font-weight: 500;
	}
	.callout-stats {
		display: flex;
		flex-wrap: wrap;
		gap: 10px 24px;
		margin: 0;
	}
	.callout-stats div {
		display: grid;
		gap: 2px;
	}
	.callout-stats dd {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 6px;
		color: var(--color-ink);
		font-size: 13px;
		font-weight: 600;
	}
	.callout-tag {
		padding: 0 6px;
		border: var(--hair);
		border-radius: var(--radius-sm);
		background: var(--color-raised);
		color: var(--color-ink-3);
		font-size: 11px;
		font-weight: 500;
		line-height: 16px;
	}
	.grid {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 16px;
		align-items: start;
		max-width: 980px;
	}
	.card {
		display: grid;
		gap: 12px;
		padding: 18px;
		border: var(--hair);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
	}
	.card-edit {
		min-width: 0;
		margin: 0;
		padding: 0;
		border: 0;
		transition: opacity var(--t-mid) var(--ease);
	}
	.card-edit:disabled {
		opacity: 0.45;
	}
	.diff-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 8px 12px;
		padding: 8px 10px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-raised);
		font-size: 12px;
		color: var(--color-ink-2);
	}
	.diff-info {
		display: flex;
		align-items: center;
		gap: 8px;
		min-width: 0;
	}
	.changed-dot {
		width: 7px;
		height: 7px;
		flex: none;
		border-radius: 50%;
		background: var(--color-changed);
	}
	.diff-discard {
		height: 28px;
		padding: 0 10px;
		font-size: 12px;
	}
	.drawer-wrap {
		max-width: 980px;
	}
	.note {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.5;
	}
	.readout {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 12px 18px;
		margin: 4px 0 0;
		padding-top: 14px;
		border-top: var(--hair);
	}
	.readout div {
		display: grid;
		gap: 2px;
	}
	dt {
		color: var(--color-ink-3);
		font-size: 12px;
	}
	dd {
		margin: 0;
		font-weight: 500;
	}
	@container view (max-width: 640px) {
		.callout-card {
			grid-template-columns: minmax(0, 1fr);
		}
		.grid {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
