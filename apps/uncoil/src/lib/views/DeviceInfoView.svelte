<script lang="ts">
	import { onMount } from 'svelte';
	import { ChevronRight, ExternalLink } from '@lucide/svelte';
	import Workspace from '#lib/components/Workspace.svelte';
	import { daemon, openExternal } from '#lib/api.ts';
	import { app } from '#lib/state.svelte.ts';
	import { pipe, loadDevices, errorText, experimentalBadge, shortName } from '#lib/daemon.svelte.ts';
	import { EXPERIMENTAL, EXPERIMENTAL_TEXT, FEATURE_NAMES, REPORT_URL, STATE_NAMES, checkReads, productId } from '#lib/checks.ts';
	import type { Capabilities, DeskDevice, DeviceDetails, DeviceKind, FeatureCheck, ProfileInfo } from '#lib/types.ts';

	let { device, desk = null }: { device: { id: string; name: string; kind: DeviceKind }; desk?: DeskDevice | null } = $props();

	let copyState = $state<'idle' | 'copied' | 'failed'>('idle');
	let copyTimer: ReturnType<typeof setTimeout> | undefined;

	onMount(() => {
		if (!pipe.loaded) loadDevices();
		return () => {
			if (copyTimer) clearTimeout(copyTimer);
		};
	});
	const s = $derived(app.status?.devices.find((d) => d.id === device.id) ?? null);
	const info = $derived(pipe.devices.find((d) => d.id === device.id) ?? null);
	const experimental = $derived(info?.support === 'experimental');

	let profiles = $state<ProfileInfo | null>(null);
	let profileError = $state<string | null>(null);
	$effect(() => {
		const id = device.id;
		const hasProfiles = !!info?.features.includes('profiles');
		profiles = null;
		profileError = null;
		if (!hasProfiles) return;
		daemon<ProfileInfo>('profile.list', id)
			.then((p) => {
				if (id !== device.id) return;
				profiles = p;
			})
			.catch((e) => {
				if (id !== device.id) return;
				profileError = errorText(e);
			});
	});

	// Firmware, keyboard layout and colour: read once per connection by the engine (read-only, any device).
	let details = $state<DeviceDetails | null>(null);
	$effect(() => {
		const id = device.id;
		details = null;
		if (!info) return;
		daemon<DeviceDetails>('info.get', id)
			.then((d) => {
				if (id !== device.id) return;
				details = d;
			})
			.catch(() => {
				if (id !== device.id) return;
				details = null;
			});
	});
	const layoutText = $derived(!details ? null : (details.layout ?? (details.layout_code !== null ? 'Not recognised' : null)));

	// Checks (experimental devices): what has been confirmed on this connection.
	let checks = $state<FeatureCheck[]>([]);
	$effect(() => {
		const id = device.id;
		checks = [];
		if (!experimental) return;
		daemon<Capabilities>('capabilities', id)
			.then((c) => {
				if (id !== device.id) return;
				checks = c.checks ?? [];
			})
			.catch(() => {
				if (id !== device.id) return;
				checks = [];
			});
	});
	const shown = $derived(checks.filter((c) => c.state !== 'not_needed'));
	let checking = $state(false);
	let checkError = $state<string | null>(null);
	async function runCheck() {
		const id = device.id;
		checking = true;
		checkError = null;
		try {
			const next = await daemon<FeatureCheck[]>('check.run', id);
			if (id !== device.id) return;
			checks = next;
		} catch (e) {
			if (id !== device.id) return;
			checkError = errorText(e);
		} finally {
			if (id === device.id) checking = false;
		}
	}

	const kind: Record<string, string> = { keyboard: 'Keyboard', mouse: 'Mouse', mousemat: 'Mouse mat', headset: 'Headset', other: 'Device' };
	const statusText = $derived(!app.status ? 'Engine not running' : s ? (s.errors ? `Connected, ${s.errors} error${s.errors === 1 ? '' : 's'}` : 'Connected') : 'Not connected');
	const lit = $derived(!!desk || !!info?.features.includes('lighting'));
	const leds = $derived(desk ? desk.shapes.length : null);
	const pid = $derived(s?.product_id ?? info?.product_id ?? null);

	// Sanitized non-PII diagnostics only: never include serial numbers, usernames, hostnames, paths, or free-form definition strings.
	const SAFE_LINKS = new Set(['wired', 'wireless', 'dongle', 'bluetooth', 'fake']);
	const safeLink = $derived(!s?.connection ? 'none' : SAFE_LINKS.has(s.connection.toLowerCase()) ? s.connection.toLowerCase() : 'other');
	const safeId = $derived(device.id.replace(/[^a-zA-Z0-9._:-]/g, '_'));
	const diagnostics = $derived.by(() => {
		const lines = [
			`App version: ${__APP_VERSION__}`,
			`Engine version: ${app.status?.version ?? 'not running'}`,
			`Device ID: ${safeId}`,
			`Kind: ${device.kind}`,
			`Support: ${info?.support ?? 'unknown'}`,
			`Status: ${statusText}`,
			`Link: ${safeLink}`,
			`USB product ID: ${pid !== null ? productId(pid) : 'unknown'}`,
			`Firmware: ${details?.firmware ?? 'unknown'}`,
			...(device.kind === 'keyboard' || details?.layout_code != null
				? [`Layout: ${details?.layout ?? 'unknown'}${details?.layout_code != null ? ` (code ${details.layout_code})` : ''}`]
				: []),
			...(details?.variant ? [`Colour: ${details.variant}`] : []),
			`Lighting: ${lit ? `${leds ?? 'unknown'} LEDs${s ? `, ${s.fps.toFixed(0)} FPS` : ''}` : 'none'}`,
			`Built-in effect: ${info?.hw_effect ? info.hw_effect.split(' ')[0] : 'none'}`,
			`Busy retries: ${s ? s.busy_retries : 'unknown'}`,
			`Errors: ${s ? s.errors : 'unknown'}`,
			`Features: ${info ? info.features.join(', ') : 'unknown'}`,
			...(profiles ? [`Profiles: ${profiles.count}/${profiles.max} (active: ${profiles.active ?? 'unknown'})`] : []),
			...(experimental && shown.length ? [`Checks: ${shown.map((c) => `${c.feature}=${c.state}`).join(', ')}`] : [])
		];
		return lines.join('\n');
	});

	async function copyDiagnostics() {
		if (copyTimer) clearTimeout(copyTimer);
		try {
			if (!navigator.clipboard?.writeText) throw new Error('Clipboard unavailable');
			await navigator.clipboard.writeText(diagnostics);
			copyState = 'copied';
		} catch {
			copyState = 'failed';
		}
		copyTimer = setTimeout(() => {
			copyState = 'idle';
		}, 2000);
	}
</script>

<Workspace title={shortName(device.name)} subtitle={kind[device.kind]} badge={experimentalBadge(device.id)}>
	<div class="grid">
		<section class="card" aria-labelledby="conn-title">
			<h2 id="conn-title" class="section-title">Device</h2>
			<dl>
				<div><dt>Status</dt><dd><span class="dot" class:on={!!s} class:warn={!!s?.errors}></span>{statusText}</dd></div>
				<div><dt>Link</dt><dd>{s?.connection ? s.connection[0].toUpperCase() + s.connection.slice(1) : '—'}</dd></div>
				{#if layoutText}<div><dt>Keyboard layout</dt><dd>{layoutText}</dd></div>{/if}
				{#if details?.variant}<div><dt>Colour</dt><dd>{details.variant}</dd></div>{/if}
				{#if lit}
					<div><dt>Lighting updates</dt><dd class="num">{s ? `${s.fps.toFixed(0)} per second` : '—'}</dd></div>
					<div><dt>LEDs</dt><dd class="num">{leds ?? '—'}</dd></div>
				{:else}
					<div><dt>Lighting</dt><dd>None</dd></div>
				{/if}
			</dl>
		</section>

		<section class="card" aria-labelledby="feat-title">
			<h2 id="feat-title" class="section-title">What uncoil can do with it</h2>
			{#if info}
				<ul class="features">
					{#each info.features as f (f)}<li>{FEATURE_NAMES[f] ?? f}</li>{/each}
				</ul>
			{:else}
				<p class="note">{pipe.unreachable ? 'The engine isn’t answering, so this can’t be checked right now.' : 'Plug the device in to see what it supports.'}</p>
			{/if}
			{#if profiles}
				<p class="note">Onboard profiles: {profiles.count} of {profiles.max} slots in use{profiles.active ? `, profile ${profiles.active} active` : ''}. Switching profiles from uncoil isn't possible yet.</p>
			{:else if profileError}
				<p class="note bad">{profileError}</p>
			{/if}
		</section>

		{#if experimental}
			<section class="card wide" aria-labelledby="exp-title">
				<div class="exp-head">
					<h2 id="exp-title" class="section-title">{EXPERIMENTAL}</h2>
					<button type="button" class="btn-quiet" onclick={() => openExternal(REPORT_URL)}>Tell us whether it works<ExternalLink size={14} /></button>
				</div>
				<p class="lead">{EXPERIMENTAL_TEXT}</p>
				<p class="note">
					Before uncoil changes anything stored on it, it runs a few read-only checks: it reads current settings and makes sure the answers look right. Until a check passes, that setting can be viewed but not changed. Checks run again each time the device is plugged in.
				</p>
				{#if shown.length}
					<ul class="checks">
						{#each shown as c (c.feature)}
							<li>
								<span class="dot" class:on={c.state === 'passed'} class:warn={c.state === 'failed'} class:hollow={c.state === 'untested'} aria-hidden="true"></span>
								<span class="cname">{FEATURE_NAMES[c.feature] ?? c.feature}</span>
								<span class="reads">Reads {checkReads(c.feature, device.kind)}</span>
								<span class="cstate">{STATE_NAMES[c.state]}</span>
								{#if c.detail}<span class="detail">{c.detail}</span>{/if}
							</li>
						{/each}
					</ul>
				{/if}
				{#if shown.some((c) => c.state === 'failed')}
					<p class="note">
						uncoil couldn't confirm this device answers the way it expects, so it won't change settings stored on it.{lit ? ' Lighting still works.' : ''} Telling us what you see helps fix the device file.
					</p>
				{/if}
				{#if checkError}<p class="outcome bad" role="alert">{checkError}</p>{/if}
				{#if info}
					<div><button type="button" class="btn-quiet" disabled={checking} onclick={runCheck}>{checking ? 'Checking…' : shown.some((c) => c.state !== 'untested') ? 'Run checks again' : 'Run checks'}</button></div>
				{/if}
			</section>
		{/if}
		<details class="card wide tech">
			<summary class="tech-summary">
				<ChevronRight size={15} class="chev" aria-hidden="true" />
				<span class="section-title">Technical details</span>
			</summary>
			<div class="tech-body">
				<dl>
					<div><dt>Device ID</dt><dd class="selectable mono">{device.id}</dd></div>
					<div><dt>USB product ID</dt><dd class="num selectable">{pid !== null ? productId(pid) : '—'}</dd></div>
					<div><dt>Firmware version</dt><dd class="num selectable">{details?.firmware ?? '—'}</dd></div>
					{#if device.kind === 'keyboard' || details?.layout_code != null}
						<div><dt>Layout code</dt><dd class="num selectable">{details?.layout_code ?? '—'}</dd></div>
					{/if}
					<div><dt>Busy retries</dt><dd class="num">{s ? s.busy_retries : '—'}</dd></div>
					<div><dt>Errors</dt><dd class="num">{s ? s.errors : '—'}</dd></div>
				</dl>
				<div class="diag-wrap">
					<div class="diag-head">
						<span class="label">Diagnostics</span>
						<button type="button" class="btn-quiet copy-btn" onclick={copyDiagnostics}>
							{copyState === 'copied' ? 'Copied' : copyState === 'failed' ? "Couldn't copy" : 'Copy'}
						</button>
					</div>
					<pre class="diag selectable">{diagnostics}</pre>
				</div>
			</div>
		</details>
	</div>
</Workspace>

<style>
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
	.wide {
		grid-column: 1 / -1;
	}
	dl {
		display: grid;
		gap: 0;
		margin: 0;
	}
	dl div {
		display: flex;
		justify-content: space-between;
		gap: 16px;
		padding: 9px 0;
		border-bottom: var(--hair);
	}
	dl div:last-child {
		border-bottom: 0;
	}
	dt {
		color: var(--color-ink-3);
	}
	dd {
		display: flex;
		align-items: center;
		gap: 8px;
		margin: 0;
		font-weight: 500;
	}
	.dot {
		width: 7px;
		height: 7px;
		flex: none;
		border-radius: 50%;
		background: var(--color-ink-4);
	}
	.dot.on {
		background: var(--color-ok);
	}
	.dot.warn {
		background: var(--color-warn);
	}
	.dot.hollow {
		background: transparent;
		box-shadow: inset 0 0 0 1px var(--color-ink-4);
	}
	.features {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.features li {
		padding: 4px 10px;
		border-radius: 999px;
		background: var(--color-surface-2);
		font-size: 12px;
		font-weight: 500;
	}
	.exp-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
	}
	.lead {
		margin: 0;
		color: var(--color-ink);
		max-width: 72ch;
	}
	.note {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.5;
		max-width: 80ch;
	}
	.bad {
		color: var(--color-warn);
	}
	.checks {
		display: grid;
		margin: 0;
		padding: 0;
		list-style: none;
		border-top: var(--hair);
	}
	.checks li {
		display: grid;
		grid-template-columns: 7px 140px minmax(0, 1fr) auto;
		align-items: center;
		gap: 4px 12px;
		padding: 9px 0;
		border-bottom: var(--hair);
	}
	.cname {
		font-weight: 500;
	}
	.reads {
		color: var(--color-ink-3);
		font-size: 12px;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.cstate {
		font-size: 12px;
		font-weight: 500;
		color: var(--color-ink-2);
	}
	.detail {
		grid-column: 2 / -1;
		color: var(--color-ink-3);
		font-size: 12px;
	}
	.tech {
		gap: 0;
		padding: 0;
	}
	.tech-summary {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 14px 18px;
		list-style: none;
		cursor: default;
	}
	.tech-summary::-webkit-details-marker {
		display: none;
	}
	.tech-summary :global(.chev) {
		color: var(--color-ink-3);
		transition: transform var(--t-fast) var(--ease);
	}
	.tech[open] .tech-summary :global(.chev) {
		transform: rotate(90deg);
	}
	.tech-body {
		display: grid;
		gap: 16px;
		padding: 0 18px 18px;
		border-top: var(--hair);
	}
	.mono {
		font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
		font-size: 12px;
	}
	.diag-wrap {
		display: grid;
		gap: 8px;
	}
	.diag-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
	}
	.copy-btn {
		height: 28px;
		padding: 0 10px;
		font-size: 12px;
	}
	.diag {
		margin: 0;
		padding: 12px 14px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-raised);
		color: var(--color-ink-2);
		font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
		font-size: 11.5px;
		line-height: 1.5;
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}
	@container view (max-width: 640px) {
		.grid {
			grid-template-columns: minmax(0, 1fr);
		}
		.checks li {
			grid-template-columns: 7px minmax(0, 1fr) auto;
		}
		.reads {
			display: none;
		}
	}
</style>
