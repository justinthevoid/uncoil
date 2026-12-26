<script lang="ts">
	import { ChevronRight, ExternalLink, Plus, Trash2 } from '@lucide/svelte';
	import Workspace from '#lib/components/Workspace.svelte';
	import { pageTitle } from '#lib/pages.ts';
	import Slider from '#lib/components/Slider.svelte';
	import Toggle from '#lib/components/Toggle.svelte';
	import OptionList from '#lib/components/OptionList.svelte';
	import { openExternal } from '#lib/api.ts';
	import { app } from '#lib/state.svelte.ts';
	import { CONFIG_DOC_URL } from '#lib/checks.ts';
	import type { Config, OpenRgbMode } from '#lib/types.ts';

	let { config, onopenpc }: { config: Config; onopenpc?: () => void } = $props();
	const d = $derived(config.display);
	const now = $derived(app.status?.display ?? null);

	// ---- OpenRGB: the PC's other lighting -----------------------------------------------------------
	const MODES: { value: OpenRgbMode; label: string }[] = [
		{ value: 'off', label: 'Off' },
		{ value: 'hardware', label: 'Hand off once at sign-in' },
		{ value: 'live', label: 'Live: follow the desk effect' }
	];
	const mode = $derived<OpenRgbMode>(config.openrgb?.mode ?? (config.openrgb_hardware_rainbow ? 'hardware' : 'off'));
	function setMode(m: OpenRgbMode) {
		config.openrgb = { ...(config.openrgb ?? { devices: [] }), mode: m };
		// Older engines read only the flag; keep it in step while the config still carries it.
		if (config.openrgb_hardware_rainbow !== undefined) config.openrgb_hardware_rainbow = m === 'hardware';
	}

	// Client-side validation mirroring `OpenRgbDevice::problem()` in uncoil-core.
	const OPENRGB_NAME_RE = /^[A-Za-z0-9 \-_.()+#&:/]{1,64}$/;
	function openRgbNameProblem(raw: string, field: 'Device name match' | 'Hardware mode'): string | null {
		if (!raw.length) return `${field} is required.`;
		if (raw.length > 64) return `${field} must be 64 characters or fewer.`;
		if (raw.startsWith('-') || raw.startsWith(' ')) return `${field} cannot start with a dash or space.`;
		if (raw.endsWith(' ')) return `${field} cannot end with a space.`;
		if (!OPENRGB_NAME_RE.test(raw)) return `${field} may only use ASCII letters, digits, spaces, and -_.()+#&:/`;
		return null;
	}

	type DeviceDraft = {
		key: number;
		match: string;
		mode: string;
		ram: boolean;
		matchError: string | null;
		modeError: string | null;
		saved: { match: string; mode: string; ram?: boolean } | null;
	};
	let nextDraftKey = 1;
	let lastSyncedDevicesJson = '';
	let deviceDrafts = $state<DeviceDraft[]>([]);
	let newMatch = $state('');
	let newMode = $state('');
	let newRam = $state(false);
	let newMatchError = $state<string | null>(null);
	let newModeError = $state<string | null>(null);

	function toDeviceEntry(row: { match: string; mode: string; ram: boolean }) {
		return row.ram ? { match: row.match, mode: row.mode, ram: true } : { match: row.match, mode: row.mode };
	}

	$effect(() => {
		const list = config.openrgb?.devices ?? [];
		const json = JSON.stringify(list);
		if (json === lastSyncedDevicesJson) return;
		lastSyncedDevicesJson = json;
		deviceDrafts = list.map((item) => ({
			key: nextDraftKey++,
			match: item.match,
			mode: item.mode,
			ram: item.ram === true,
			matchError: openRgbNameProblem(item.match, 'Device name match'),
			modeError: openRgbNameProblem(item.mode, 'Hardware mode'),
			saved: toDeviceEntry({ match: item.match, mode: item.mode, ram: item.ram === true })
		}));
	});

	function commitValidDrafts() {
		const nextDevices = deviceDrafts
			.map((row) =>
				!openRgbNameProblem(row.match, 'Device name match') && !openRgbNameProblem(row.mode, 'Hardware mode')
					? toDeviceEntry(row)
					: row.saved
			)
			.filter((entry): entry is { match: string; mode: string; ram?: boolean } => entry !== null);
		lastSyncedDevicesJson = JSON.stringify(nextDevices);
		config.openrgb = { ...(config.openrgb ?? { devices: [] }), devices: nextDevices };
	}

	function updateDraft(index: number, patch: Partial<Pick<DeviceDraft, 'match' | 'mode' | 'ram'>>) {
		const row = deviceDrafts[index];
		if (!row) return;
		if (patch.match !== undefined) row.match = patch.match;
		if (patch.mode !== undefined) row.mode = patch.mode;
		if (patch.ram !== undefined) row.ram = patch.ram;
		row.matchError = openRgbNameProblem(row.match, 'Device name match');
		row.modeError = openRgbNameProblem(row.mode, 'Hardware mode');
		if (!row.matchError && !row.modeError) {
			row.saved = toDeviceEntry(row);
			commitValidDrafts();
		}
	}

	function removeDraft(index: number) {
		deviceDrafts.splice(index, 1);
		commitValidDrafts();
	}

	function addDevice(e: SubmitEvent) {
		e.preventDefault();
		const mErr = openRgbNameProblem(newMatch, 'Device name match');
		const modeErr = openRgbNameProblem(newMode, 'Hardware mode');
		newMatchError = mErr;
		newModeError = modeErr;
		if (mErr || modeErr) return;
		const entry = toDeviceEntry({ match: newMatch, mode: newMode, ram: newRam });
		deviceDrafts.push({
			key: nextDraftKey++,
			match: entry.match,
			mode: entry.mode,
			ram: entry.ram === true,
			matchError: null,
			modeError: null,
			saved: entry
		});
		commitValidDrafts();
		newMatch = '';
		newMode = '';
		newRam = false;
	}

	// Live mode SDK server port (1024-65535, default 6742).
	let lastSyncedPort = '';
	let portDraft = $state('6742');
	let portError = $state<string | null>(null);

	$effect(() => {
		const port = String(config.openrgb?.live?.port ?? 6742);
		if (port === lastSyncedPort) return;
		lastSyncedPort = port;
		portDraft = port;
		portError = null;
	});

	function onPortInput(raw: string) {
		portDraft = raw;
		const trimmed = raw.trim();
		if (!/^\d+$/.test(trimmed)) {
			portError = 'Enter a port number from 1024 to 65535. Not saved until fixed.';
			return;
		}
		const n = Number(trimmed);
		if (!Number.isInteger(n) || n < 1024 || n > 65535) {
			portError = 'Enter a port number from 1024 to 65535. Not saved until fixed.';
			return;
		}
		portError = null;
		lastSyncedPort = String(n);
		const o = config.openrgb ?? { devices: [] };
		config.openrgb = { ...o, live: { port: n, exclude: [], ...o.live } };
		config.openrgb.live!.port = n;
	}

	const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);
	const live = $derived(app.status?.openrgb ?? null);
	const liveText = $derived.by(() => {
		if (!app.status) return 'The engine isn’t running.';
		if (!live || live.state === 'off') return 'Starting…';
		const n = live.devices.length;
		if (live.state === 'connected') return `Connected to OpenRGB, ${n} ${n === 1 ? 'device' : 'devices'}.`;
		if (live.state === 'waiting') return live.detail ?? 'Waiting for OpenRGB to start.';
		return live.detail ?? 'uncoil couldn’t talk to OpenRGB.';
	});
	const serverOriginText = $derived.by(() => {
		if (!app.status || !live || live.state === 'off') return '';
		return live.ours ? 'Server: managed by uncoil’s OpenRGB task.' : 'Server: external OpenRGB instance.';
	});
</script>

<Workspace title={pageTitle('settings')} scope="computer" subtitle={now ? `Your display is ${now}; lighting is at ${Math.round((app.status?.level ?? 1) * 100)}%.` : 'How lighting follows your monitor, frame rate and other RGB on your PC.'}>
	<section class="card" aria-labelledby="display-title">
		<h2 id="display-title" class="section-title">{isMac ? 'When the display sleeps' : 'When the display sleeps or dims'}</h2>
		<Toggle label="Turn lighting off when the display sleeps" bind:checked={d.off_when_display_off} hint={isMac ? 'Fades the desk out when macOS turns the display off, and back when it wakes, like Synapse does.' : 'Fades the desk out when Windows turns the display off, and back when it wakes, like Synapse does.'} />
		{#if !isMac}
			<Slider label="Brightness while the display is dimmed" min={0} max={100} bind:value={() => Math.round(d.dim_level * 100), (v) => (d.dim_level = v / 100)} format={(v) => `${Math.round(v)}%`} hint="Windows dims the screen shortly before it sleeps. Lighting follows it down to this level." />
		{/if}
		<Slider label="Fade time" min={0} max={5} step={0.1} bind:value={d.fade_s} format={(v) => `${v.toFixed(1)} s`} hint="How long lighting takes to fade out or come back." />
	</section>

	<section class="card" aria-labelledby="rgb-title">
		<div class="head">
			<h2 id="rgb-title" class="section-title">Motherboard, GPU and RAM lighting</h2>
			<p class="hint">uncoil uses OpenRGB for the lighting on the rest of your PC. Razer devices are always left to uncoil.</p>
		</div>
		<OptionList label="OpenRGB" options={MODES} value={mode} onchange={setMode} />

		{#if mode === 'hardware'}
			<p class="hint">
				When you sign in, OpenRGB runs once to put each listed device on its own built-in mode, then exits. Both fields must be plain ASCII names (1–64 chars, no leading dash or space).
			</p>
			<div class="orgb-editor">
				{#if deviceDrafts.length}
					<ul class="device-list" aria-label="OpenRGB hardware devices">
						{#each deviceDrafts as row, i (row.key)}
							<li class="device-row">
								<div class="row-fields">
									<label class="field">
										<span class="label">Device name match</span>
										<input
											class="input"
											type="text"
											maxlength="64"
											aria-invalid={row.matchError ? 'true' : undefined}
											value={row.match}
											oninput={(e) => updateDraft(i, { match: e.currentTarget.value })}
										/>
									</label>
									<label class="field">
										<span class="label">Hardware mode</span>
										<input
											class="input"
											type="text"
											maxlength="64"
											aria-invalid={row.modeError ? 'true' : undefined}
											value={row.mode}
											oninput={(e) => updateDraft(i, { mode: e.currentTarget.value })}
										/>
									</label>
								</div>
								<div class="row-foot">
									<label class="check">
										<input
											type="checkbox"
											checked={row.ram}
											onchange={(e) => updateDraft(i, { ram: e.currentTarget.checked })}
										/>
										<span>RAM on SMBus</span>
									</label>
									<button type="button" class="btn-quiet small-btn" aria-label="Remove {row.match || 'device'}" onclick={() => removeDraft(i)}>
										<Trash2 size={13} />Remove
									</button>
								</div>
								{#if row.matchError || row.modeError}
									<p class="field-err" role="alert">
										{row.matchError ?? row.modeError} Not saved until fixed.
									</p>
								{/if}
							</li>
						{/each}
					</ul>
				{:else}
					<p class="hint">No devices listed yet.</p>
				{/if}

				<form class="add-device" onsubmit={addDevice}>
					<div class="row-fields">
						<label class="field">
							<span class="label">Device name match</span>
							<input
								class="input"
								type="text"
								maxlength="64"
								placeholder="e.g. GeForce"
								aria-invalid={newMatchError ? 'true' : undefined}
								bind:value={newMatch}
								oninput={() => {
									if (newMatchError) newMatchError = openRgbNameProblem(newMatch, 'Device name match');
								}}
							/>
						</label>
						<label class="field">
							<span class="label">Hardware mode</span>
							<input
								class="input"
								type="text"
								maxlength="64"
								placeholder="e.g. Rainbow Wave"
								aria-invalid={newModeError ? 'true' : undefined}
								bind:value={newMode}
								oninput={() => {
									if (newModeError) newModeError = openRgbNameProblem(newMode, 'Hardware mode');
								}}
							/>
						</label>
					</div>
					<div class="row-foot">
						<label class="check">
							<input type="checkbox" bind:checked={newRam} />
							<span>RAM on SMBus</span>
						</label>
						<button type="submit" class="btn-quiet small-btn"><Plus size={13} />Add device</button>
					</div>
					{#if newMatchError || newModeError}
						<p class="field-err" role="alert">{newMatchError ?? newModeError}</p>
					{/if}
				</form>
			</div>
		{:else if mode === 'live'}
			<p class="hint">OpenRGB runs in the background and uncoil sends it the desk effect, so the rest of your PC lights up with your Razer devices. Brightness and the display settings above apply to it too.</p>
			<div class="live-status">
				<p class="status" role="status"><span class="dot" class:on={live?.state === 'connected'} class:warn={live?.state === 'error'} aria-hidden="true"></span>{liveText}</p>
				{#if serverOriginText}<p class="hint">{serverOriginText}</p>{/if}
			</div>
			<label class="field port-field">
				<span class="label">SDK server port</span>
				<input
					class="input num"
					type="number"
					min="1024"
					max="65535"
					step="1"
					inputmode="numeric"
					aria-invalid={portError ? 'true' : undefined}
					value={portDraft}
					oninput={(e) => onPortInput(e.currentTarget.value)}
				/>
				<span class="hint">Localhost port OpenRGB listens on (1024–65535, default 6742).</span>
				{#if portError}<span class="field-err" role="alert">{portError}</span>{/if}
			</label>
		{/if}

		{#if mode !== 'off'}
			{#if isMac}
				<p class="hint">
					OpenRGB integration on macOS is optional and requires OpenRGB installed at <code>/Applications/OpenRGB.app</code> with a root-owned settings folder.
				</p>
			{:else}
				<p class="hint">
					It needs OpenRGB installed and uncoil installed with <code>-OpenRgb</code> (<code>scripts\install-task.ps1 -OpenRgb</code>, one administrator prompt), because OpenRGB needs administrator rights to reach the motherboard and RAM.
				</p>
			{/if}
			<div class="card-actions">
				{#if mode === 'live' && onopenpc}
					<button type="button" class="btn-quiet" onclick={onopenpc}>Open PC lighting</button>
				{/if}
				<button type="button" class="btn-quiet" onclick={() => openExternal(CONFIG_DOC_URL)}>Configuration guide<ExternalLink size={14} /></button>
			</div>
		{/if}
	</section>

	<details class="card advanced">
		<summary class="advanced-summary">
			<ChevronRight size={15} class="chev" aria-hidden="true" />
			<span class="section-title">Advanced</span>
		</summary>
		<div class="advanced-body">
			<Slider
				label="Frame rate"
				min={5}
				max={60}
				step={1}
				bind:value={config.fps}
				format={(v) => `${Math.round(v)} FPS`}
				ends={['5 FPS', '60 FPS']}
				hint="Higher frame rates make moving effects smoother and use slightly more CPU. Lower values are lighter (default: 30 FPS)."
			/>
		</div>
	</details>
</Workspace>

<style>
	.card {
		display: grid;
		gap: 20px;
		max-width: 720px;
		padding: 18px 20px;
		border: var(--hair);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
	}
	.head {
		display: grid;
		gap: 4px;
	}
	.head .section-title {
		margin: 0;
	}
	.hint {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.5;
		max-width: 72ch;
	}
	code {
		white-space: nowrap;
		font-size: 11.5px;
		color: var(--color-ink-2);
	}
	.live-status {
		display: grid;
		gap: 4px;
	}
	.status {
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
	.card :global(.list) {
		margin: -8px -12px;
	}
	.orgb-editor {
		display: grid;
		gap: 12px;
	}
	.device-list {
		display: grid;
		gap: 10px;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.device-row,
	.add-device {
		display: grid;
		gap: 10px;
		padding: 12px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-raised);
	}
	.row-fields {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 10px;
	}
	.field {
		display: grid;
		gap: 5px;
		min-width: 0;
	}
	.port-field {
		max-width: 320px;
	}
	.row-foot {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
	}
	.check {
		display: inline-flex;
		align-items: center;
		gap: 7px;
		font-size: 12px;
		color: var(--color-ink-2);
	}
	.small-btn {
		height: 28px;
		padding: 0 10px;
		font-size: 12px;
	}
	.field-err {
		margin: 0;
		color: var(--color-warn);
		font-size: 12px;
		line-height: 1.4;
	}
	.input[aria-invalid='true'] {
		border-color: var(--color-warn);
	}
	.card-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
	.advanced {
		gap: 0;
		padding: 0;
	}
	.advanced-summary {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 14px 20px;
		list-style: none;
		cursor: default;
	}
	.advanced-summary::-webkit-details-marker {
		display: none;
	}
	.advanced-summary :global(.chev) {
		color: var(--color-ink-3);
		transition: transform var(--t-fast) var(--ease);
	}
	.advanced[open] .advanced-summary :global(.chev) {
		transform: rotate(90deg);
	}
	.advanced-body {
		display: grid;
		gap: 14px;
		padding: 16px 20px 20px;
		border-top: var(--hair);
	}
	@container view (max-width: 600px) {
		.row-fields {
			grid-template-columns: minmax(0, 1fr);
		}
	}
</style>
