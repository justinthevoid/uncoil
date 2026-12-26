<script lang="ts">
	// Shown where a feature needs uncoild's control pipe and it isn't answering (or the device is away).
	import { loadDevices } from '#lib/daemon.svelte.ts';
	import { pageSubject, type PageId } from '#lib/pages.ts';
	import { openExternal } from '#lib/api.ts';

	const RELEASES = 'https://github.com/justinthevoid/uncoil/releases';
	const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);

	let { page, unreachable = true }: { page: PageId; unreachable?: boolean } = $props();
	const what = $derived(pageSubject(page));
</script>

<div class="unavail">
	{#if unreachable}
		<h1 class="page-title">The engine isn't answering</h1>
		{#if isMac}
			<p>{what} talks to your devices through the uncoil engine, and it isn't responding. If it isn't installed yet, build the release binaries and run <code>scripts/install-launchagent.sh</code>; if it is, it may still be starting.</p>
		{:else}
			<p>{what} talks to your devices through the uncoil engine, and it isn't responding. If it isn't installed yet, download <code>uncoild.exe</code> and <code>install-task.ps1</code> from the <button type="button" class="link" onclick={() => openExternal(RELEASES)}>releases page</button> and run the script; if it is, it may still be starting.</p>
		{/if}
	{:else}
		<h1 class="page-title">This device isn't connected</h1>
		<p>{what} needs the device plugged in (or its receiver connected). It's picked up again within a few seconds of coming back.</p>
	{/if}
	<div class="actions">
		<button type="button" class="btn-quiet" onclick={loadDevices}>Try again</button>
		<button type="button" class="btn-quiet" onclick={() => window.dispatchEvent(new CustomEvent('uncoil:open-engine'))}>Open Engine diagnostics</button>
	</div>
</div>

<style>
	.unavail {
		display: grid;
		gap: 12px;
		justify-items: start;
		max-width: 560px;
		padding: 28px;
	}
	p {
		margin: 0;
		color: var(--color-ink-2);
		line-height: 1.55;
	}
	.link {
		color: var(--color-ink);
		text-decoration: underline;
		text-underline-offset: 2px;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
	code {
		font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
		font-size: 12px;
		color: var(--color-ink);
	}
</style>
