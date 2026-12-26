<script lang="ts">
	import { onMount } from 'svelte';
	import { ChevronRight, FolderOpen, RefreshCw } from '@lucide/svelte';
	import Workspace from '#lib/components/Workspace.svelte';
	import { pageTitle } from '#lib/pages.ts';
	import { controlEngine, openConfigDir, readEngineLog } from '#lib/api.ts';
	import { loadDevices, pipe, shortName } from '#lib/daemon.svelte.ts';
	import { app, pollStatus } from '#lib/state.svelte.ts';
	import type { EngineLog } from '#lib/types.ts';

	interface Props {
		dismissedConflicts?: string[];
		ondismissconflict?: (appName: string) => void;
		onrestoreconflict?: (appName: string) => void;
	}

	let { dismissedConflicts = [], ondismissconflict, onrestoreconflict }: Props = $props();

	const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);
	const isWin = typeof navigator !== 'undefined' && /Win/i.test(navigator.userAgent);
	const osLabel = isMac ? 'macOS' : isWin ? 'Windows' : 'Other';
	const SAFE_LINKS = new Set(['wired', 'wireless', 'dongle', 'bluetooth', 'fake']);
	const sanitizeId = (id: string) => id.replace(/[^a-zA-Z0-9._:-]/g, '_');
	const safeLink = (conn: string) => (SAFE_LINKS.has(conn.toLowerCase()) ? conn.toLowerCase() : 'other');

	let nowUnix = $state(Math.floor(Date.now() / 1000));
	let actionBusy = $state<'start' | 'restart' | null>(null);
	let retrying = $state(false);
	let openingDir = $state(false);
	let actionMessage = $state<{ bad: boolean; text: string } | null>(null);
	let copyState = $state<'idle' | 'copied' | 'failed'>('idle');
	let copyTimer: ReturnType<typeof setTimeout> | undefined;
	const pollTimers = new Set<ReturnType<typeof setTimeout>>();

	// Log viewer (collapsed by default, lazy-loaded on first open).
	let logOpen = $state(false);
	let logLoaded = $state(false);
	let logLoading = $state(false);
	let logError = $state<string | null>(null);
	let log = $state<EngineLog | null>(null);

	onMount(() => {
		const id = setInterval(() => {
			nowUnix = Math.floor(Date.now() / 1000);
		}, 1000);
		return () => {
			clearInterval(id);
			if (copyTimer) clearTimeout(copyTimer);
			for (const t of pollTimers) clearTimeout(t);
			pollTimers.clear();
		};
	});

	const s = $derived(app.status);
	const engineState = $derived(!app.statusKnown ? 'checking' : s ? 'running' : 'stopped');
	const statusLabel = $derived(engineState === 'checking' ? 'Checking…' : engineState === 'running' ? 'Running' : 'Not running');
	const versionMatches = $derived(s ? s.version === __APP_VERSION__ : null);
	const pipeLabel = $derived(!pipe.loaded && engineState === 'checking' ? 'Checking…' : s && !pipe.unreachable ? 'Connected' : 'Not answering');

	function formatUptime(startedUnix: number): string {
		const secs = Math.max(0, nowUnix - startedUnix);
		if (secs < 60) return `${secs}s`;
		const mins = Math.floor(secs / 60);
		if (mins < 60) return `${mins}m ${secs % 60}s`;
		const hours = Math.floor(mins / 60);
		if (hours < 24) return `${hours}h ${mins % 60}m`;
		const days = Math.floor(hours / 24);
		return `${days}d ${hours % 24}h`;
	}

	const formatMb = (bytes: number) => `${(bytes / 1048576).toFixed(1)} MB`;
	const uptimeText = $derived(s ? formatUptime(s.started_unix) : '—');
	const memoryText = $derived(s?.memory_bytes ? formatMb(s.memory_bytes) : '—');
	const cpuText = $derived(s ? `${s.cpu_percent.toFixed(1)}% of one core` : '—');

	const devices = $derived(s?.devices ?? []);
	const allConflicts = $derived(s?.conflicts ?? []);
	const activeConflicts = $derived(allConflicts.filter((c) => !dismissedConflicts.includes(c.app)));
	const dismissedItems = $derived(allConflicts.filter((c) => dismissedConflicts.includes(c.app)));

	function scheduleRefresh() {
		for (const delay of [400, 1500]) {
			const t = setTimeout(() => {
				pollTimers.delete(t);
				void Promise.all([pollStatus(), loadDevices()]);
			}, delay);
			pollTimers.add(t);
		}
	}

	async function runControl(action: 'start' | 'restart') {
		actionBusy = action;
		actionMessage = null;
		try {
			await controlEngine(action);
			actionMessage = {
				bad: false,
				text: action === 'start' ? 'Asked the engine to start. Checking status…' : 'Asked the engine to restart. Checking status…'
			};
			scheduleRefresh();
		} catch (e) {
			actionMessage = { bad: true, text: e instanceof Error ? e.message : String(e) };
		} finally {
			actionBusy = null;
		}
	}

	async function retryConnection() {
		retrying = true;
		actionMessage = null;
		try {
			await Promise.all([pollStatus(), loadDevices()]);
		} finally {
			retrying = false;
		}
	}

	async function handleOpenConfigDir() {
		openingDir = true;
		actionMessage = null;
		try {
			await openConfigDir();
		} catch (e) {
			actionMessage = { bad: true, text: e instanceof Error ? e.message : String(e) };
		} finally {
			openingDir = false;
		}
	}

	async function fetchLog() {
		logLoading = true;
		logError = null;
		try {
			log = await readEngineLog(200);
			logLoaded = true;
		} catch (e) {
			logError = e instanceof Error ? e.message : String(e);
		} finally {
			logLoading = false;
		}
	}

	function onLogToggle(e: Event) {
		const el = e.currentTarget as HTMLDetailsElement;
		logOpen = el.open;
		if (el.open && !logLoaded && !logLoading) {
			void fetchLog();
		}
	}

	// Sanitized non-PII diagnostics only: never include usernames, home paths, serial numbers, or machine names.
	const diagnostics = $derived.by(() => {
		const lines = [
			`App version: ${__APP_VERSION__}`,
			`OS: ${osLabel}`,
			`Engine status: ${statusLabel}`,
			`Engine version: ${s?.version ?? 'not running'}`,
			`Version match: ${versionMatches === null ? 'unknown' : versionMatches ? 'match' : 'mismatch'}`,
			`Control pipe: ${pipeLabel}`,
			`Uptime: ${uptimeText}`,
			`Memory: ${memoryText}`,
			`CPU: ${s ? `${s.cpu_percent.toFixed(1)}%` : '—'}`
		];
		if (s?.openrgb) {
			lines.push(
				`OpenRGB: ${s.openrgb.state} (${s.openrgb.devices.length} devices, server: ${s.openrgb.ours ? 'uncoil-managed' : 'external'})`
			);
		}
		if (allConflicts.length) {
			const summary = allConflicts.map((c) => `${sanitizeId(c.app)} (${dismissedConflicts.includes(c.app) ? 'dismissed' : 'active'})`);
			lines.push(`Conflicts: ${summary.join(', ')}`);
		} else {
			lines.push('Conflicts: none');
		}
		if (devices.length) {
			lines.push('Devices:');
			for (const d of devices) {
				lines.push(
					`  - ${sanitizeId(d.id)}: link=${safeLink(d.connection)}, fps=${d.fps.toFixed(1)}, busy_retries=${d.busy_retries}, errors=${d.errors}`
				);
			}
		} else {
			lines.push('Devices: none');
		}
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

<Workspace title={pageTitle('engine')} subtitle="Background engine health, version match, conflicts and sanitized diagnostics.">
	<div class="grid">
		<section class="card" aria-labelledby="engine-status-title">
			<h2 id="engine-status-title" class="section-title">Status</h2>
			<dl>
				<div>
					<dt>Engine</dt>
					<dd><span class="dot" class:on={engineState === 'running'} class:warn={engineState === 'stopped'} aria-hidden="true"></span>{statusLabel}</dd>
				</div>
				<div>
					<dt>App version</dt>
					<dd class="num selectable">{__APP_VERSION__}</dd>
				</div>
				<div>
					<dt>Engine version</dt>
					<dd class="version-dd">
						<span class="num selectable">{s?.version ?? '—'}</span>
						{#if versionMatches === true}
							<span class="match"><span class="dot on" aria-hidden="true"></span>Matches app</span>
						{:else if versionMatches === false}
							<span class="match warn"><span class="dot warn" aria-hidden="true"></span>Version mismatch</span>
						{/if}
					</dd>
				</div>
				<div><dt>Control pipe</dt><dd>{pipeLabel}</dd></div>
				<div><dt>Uptime</dt><dd class="num">{uptimeText}</dd></div>
				<div><dt>Memory</dt><dd class="num">{memoryText}</dd></div>
				<div><dt>CPU</dt><dd class="num">{cpuText}</dd></div>
			</dl>
		</section>

		<section class="card actions-card" aria-labelledby="engine-actions-title">
			<h2 id="engine-actions-title" class="section-title">Controls</h2>
			<div class="actions">
				{#if engineState === 'running'}
					<button type="button" class="btn-quiet" disabled={actionBusy !== null} onclick={() => void runControl('restart')}>
						<RefreshCw size={14} />{actionBusy === 'restart' ? 'Restarting…' : 'Restart engine'}
					</button>
				{:else}
					<button type="button" class="btn" disabled={actionBusy !== null} onclick={() => void runControl('start')}>
						{actionBusy === 'start' ? 'Starting…' : 'Start engine'}
					</button>
				{/if}
				<button type="button" class="btn-quiet" disabled={retrying} onclick={() => void retryConnection()}>
					{retrying ? 'Checking…' : 'Retry connection'}
				</button>
				<button type="button" class="btn-quiet" disabled={openingDir} onclick={() => void handleOpenConfigDir()}>
					<FolderOpen size={14} />Open config folder
				</button>
				<button type="button" class="btn-quiet" onclick={() => void copyDiagnostics()}>
					{copyState === 'copied' ? 'Copied' : copyState === 'failed' ? "Couldn't copy" : 'Copy sanitized diagnostics'}
				</button>
			</div>
			<p class="note">
				{#if isMac}
					Starts or restarts the installed <code>LaunchAgent</code> for your user account without elevating.
				{:else}
					Starts or restarts the installed <code>uncoil</code> scheduled task without elevating.
				{/if}
				Copied diagnostics omit usernames, home paths, serial numbers and machine names.
			</p>
			{#if versionMatches === false}
				<p class="outcome bad" role="status">Engine version ({s?.version}) does not match this app ({__APP_VERSION__}). Update one so they match.</p>
			{/if}
			{#if actionMessage}
				<p class="outcome" class:bad={actionMessage.bad} role="status">{actionMessage.text}</p>
			{/if}
		</section>

		<section class="card wide" aria-labelledby="engine-devices-title">
			<h2 id="engine-devices-title" class="section-title">Device health</h2>
			{#if devices.length}
				<div class="table" role="table" aria-label="Per-device engine health">
					<div class="tr th" role="row">
						<span role="columnheader">Device</span>
						<span role="columnheader">Link</span>
						<span role="columnheader" class="r">FPS</span>
						<span role="columnheader" class="r">Busy retries</span>
						<span role="columnheader" class="r">Errors</span>
					</div>
					{#each devices as d (d.id)}
						{@const link = safeLink(d.connection)}
						<div class="tr" role="row">
							<span role="cell" class="dev-cell">
								<b>{shortName(d.name)}</b>
								<small class="mono selectable">{sanitizeId(d.id)}</small>
							</span>
							<span role="cell">{link[0].toUpperCase() + link.slice(1)}</span>
							<span role="cell" class="r num">{d.fps.toFixed(1)}</span>
							<span role="cell" class="r num">{d.busy_retries}</span>
							<span role="cell" class="r num err-cell" class:has-err={d.errors > 0}>
								{#if d.errors > 0}<span class="dot warn" aria-hidden="true"></span>{/if}{d.errors}
							</span>
						</div>
					{/each}
				</div>
			{:else}
				<p class="note">{engineState === 'running' ? 'No supported devices are currently reported by the engine.' : 'Start the engine to see per-device frame rates, busy retries and errors.'}</p>
			{/if}
		</section>

		<section class="card wide" aria-labelledby="engine-conflicts-title">
			<h2 id="engine-conflicts-title" class="section-title">Conflicts</h2>
			{#if activeConflicts.length || dismissedItems.length}
				<ul class="conflicts">
					{#each activeConflicts as c (c.app)}
						<li class="conflict-row">
							<span class="dot warn" aria-hidden="true"></span>
							<div class="conflict-copy">
								<b>{c.app}</b>
								<p class="note">{c.detail}</p>
							</div>
							{#if ondismissconflict}
								<button type="button" class="btn-quiet small-btn" onclick={() => ondismissconflict(c.app)}>Dismiss</button>
							{/if}
						</li>
					{/each}
					{#each dismissedItems as c (c.app)}
						<li class="conflict-row dismissed">
							<span class="dot" aria-hidden="true"></span>
							<div class="conflict-copy">
								<div class="conflict-head">
									<b>{c.app}</b>
									<span class="tag">Dismissed for this session</span>
								</div>
								<p class="note">{c.detail}</p>
							</div>
							{#if onrestoreconflict}
								<button type="button" class="btn-quiet small-btn" onclick={() => onrestoreconflict(c.app)}>Show notice</button>
							{/if}
						</li>
					{/each}
				</ul>
			{:else}
				<p class="note">{engineState === 'running' ? 'No conflicting lighting software detected.' : 'Conflict checks run while the engine is active.'}</p>
			{/if}
		</section>

		<details class="card wide log-card" open={logOpen} ontoggle={onLogToggle}>
			<summary class="log-summary">
				<ChevronRight size={15} class="chev" aria-hidden="true" />
				<span class="section-title">View engine log</span>
			</summary>
			<div class="log-body">
				<div class="log-head">
					<span class="note">
						{#if log?.truncated}
							Showing the most recent {log.lines.length} sanitized lines (older lines omitted).
						{:else if log?.exists}
							{log.lines.length} sanitized {log.lines.length === 1 ? 'line' : 'lines'} from <code>uncoild.log</code>.
						{:else}
							Home directory paths are redacted before display.
						{/if}
					</span>
					<button type="button" class="btn-quiet small-btn" disabled={logLoading} onclick={() => void fetchLog()}>
						<RefreshCw size={13} />{logLoading ? 'Refreshing…' : 'Refresh'}
					</button>
				</div>
				{#if logError}
					<p class="outcome bad" role="alert">Couldn't read the engine log. {logError}</p>
				{:else if logLoading && !log}
					<p class="note">Loading engine log…</p>
				{:else if log && !log.exists}
					<p class="note">No engine log file exists yet. It is created the first time <code>uncoild</code> writes an entry.</p>
				{:else if log && log.lines.length === 0}
					<p class="note">The engine log file is empty.</p>
				{:else if log}
					<pre class="log selectable">{log.lines.join('\n')}</pre>
				{/if}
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
		align-items: baseline;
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
		text-align: right;
	}
	.version-dd {
		flex-wrap: wrap;
		justify-content: flex-end;
	}
	.match {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		color: var(--color-ink-2);
		font-size: 12px;
		font-weight: 500;
	}
	.match.warn {
		color: var(--color-warn);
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
	.actions-card {
		align-content: start;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
	.small-btn {
		height: 28px;
		padding: 0 10px;
		font-size: 12px;
	}
	.note {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.5;
		max-width: 76ch;
	}
	code {
		font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
		font-size: 11.5px;
		color: var(--color-ink-2);
	}
	.mono {
		font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
		font-size: 11.5px;
	}
	.table {
		display: grid;
		border: var(--hair);
		border-radius: var(--radius);
		overflow: hidden;
	}
	.tr {
		display: grid;
		grid-template-columns: minmax(0, 2fr) minmax(0, 0.9fr) 72px 104px 76px;
		align-items: center;
		gap: 12px;
		min-height: 48px;
		padding: 8px 14px;
		border-top: var(--hair);
	}
	.th {
		min-height: 34px;
		padding-top: 6px;
		padding-bottom: 6px;
		border-top: 0;
		background: var(--color-raised);
		color: var(--color-ink-3);
		font-size: 12px;
		font-weight: 500;
	}
	.dev-cell {
		display: grid;
		gap: 2px;
		min-width: 0;
	}
	.dev-cell b {
		font-weight: 600;
	}
	.dev-cell small {
		color: var(--color-ink-3);
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.r {
		text-align: right;
	}
	.err-cell {
		display: inline-flex;
		align-items: center;
		justify-content: flex-end;
		gap: 6px;
	}
	.err-cell.has-err {
		color: var(--color-warn);
		font-weight: 600;
	}
	.conflicts {
		display: grid;
		gap: 0;
		margin: 0;
		padding: 0;
		list-style: none;
		border-top: var(--hair);
	}
	.conflict-row {
		display: grid;
		grid-template-columns: 7px minmax(0, 1fr) auto;
		align-items: start;
		gap: 10px 12px;
		padding: 12px 0;
		border-bottom: var(--hair);
	}
	.conflict-row:last-child {
		border-bottom: 0;
		padding-bottom: 2px;
	}
	.conflict-row > .dot {
		margin-top: 6px;
	}
	.conflict-row.dismissed {
		opacity: 0.78;
	}
	.conflict-copy {
		display: grid;
		gap: 4px;
		min-width: 0;
	}
	.conflict-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px;
	}
	.tag {
		padding: 1px 6px;
		border: var(--hair-strong);
		border-radius: var(--radius-sm);
		color: var(--color-ink-3);
		font-size: 11px;
		font-weight: 500;
		line-height: 16px;
	}
	.log-card {
		gap: 0;
		padding: 0;
	}
	.log-summary {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 14px 18px;
		list-style: none;
		cursor: default;
	}
	.log-summary::-webkit-details-marker {
		display: none;
	}
	.log-summary :global(.chev) {
		color: var(--color-ink-3);
		transition: transform var(--t-fast) var(--ease);
	}
	.log-card[open] .log-summary :global(.chev) {
		transform: rotate(90deg);
	}
	.log-body {
		display: grid;
		gap: 10px;
		padding: 14px 18px 18px;
		border-top: var(--hair);
	}
	.log-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
	}
	.log {
		margin: 0;
		max-height: 320px;
		overflow: auto;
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
	@container view (max-width: 680px) {
		.grid {
			grid-template-columns: minmax(0, 1fr);
		}
		.tr {
			grid-template-columns: minmax(0, 1.8fr) minmax(0, 0.8fr) 58px 80px 60px;
			gap: 8px;
			padding: 8px 10px;
		}
	}
</style>
