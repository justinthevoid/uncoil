<script lang="ts" module>
	import type { Theme } from '#lib/types.ts';

	export function applyTheme(theme: Theme) {
		if (typeof document === 'undefined') return;
		if (theme === 'system') delete document.documentElement.dataset.theme;
		else document.documentElement.dataset.theme = theme;
	}
</script>

<script lang="ts">
	// The app's own preferences: appearance, the tray/menu bar icon, starting at login and battery notifications.
	// They live in the app's settings file (src-tauri `AppSettings`), not in the engine's config.json.
	import { onMount } from 'svelte';
	import Workspace from '#lib/components/Workspace.svelte';
	import { pageTitle } from '#lib/pages.ts';
	import Segmented from '#lib/components/Segmented.svelte';
	import Slider from '#lib/components/Slider.svelte';
	import Toggle from '#lib/components/Toggle.svelte';
	import { getAppSettings, saveAppSettings } from '#lib/api.ts';
	import type { AppSettings } from '#lib/types.ts';

	let settings = $state<AppSettings | null>(null);
	let error = $state<string | null>(null);
	let saved = '';

	const THEME_OPTIONS: { value: Theme; label: string }[] = [
		{ value: 'system', label: 'System' },
		{ value: 'light', label: 'Light' },
		{ value: 'dark', label: 'Dark' }
	];

	onMount(async () => {
		try {
			const s = await getAppSettings();
			const normalized: AppSettings = { ...s, theme: s.theme ?? 'system' };
			saved = JSON.stringify(normalized);
			settings = normalized;
			applyTheme(normalized.theme ?? 'system');
		} catch (e) {
			error = String(e);
		}
	});

	// Save each change straight away (the tray and the battery check read the file).
	$effect(() => {
		if (!settings) return;
		const json = JSON.stringify(settings);
		if (json === saved) return;
		saved = json;
		saveAppSettings(JSON.parse(json))
			.then(() => (error = null))
			.catch((e) => (error = String(e)));
	});

	function setTheme(theme: Theme) {
		if (!settings) return;
		settings.theme = theme;
		applyTheme(theme);
	}

	const pct = (v: number) => `${Math.round(v)}%`;
	const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);
</script>

<Workspace title={pageTitle('app')} scope="computer" subtitle={isMac ? 'Appearance, menu bar icon and battery notifications. The engine keeps your lighting running either way.' : 'Appearance, tray icon and battery notifications. The engine keeps your lighting running either way.'}>
	{#if settings}
		<section class="card" aria-labelledby="appearance-title">
			<h2 id="appearance-title" class="section-title">Appearance</h2>
			<div class="field">
				<span class="label">Theme</span>
				<div class="theme-seg">
					<Segmented label="Theme" options={THEME_OPTIONS} value={settings.theme ?? 'system'} onchange={setTheme} />
				</div>
				<p class="hint">Follow {isMac ? 'macOS' : 'Windows'} automatically, or keep the window light or dark.</p>
			</div>
		</section>
		<section class="card" aria-labelledby="tray-title">
			<h2 id="tray-title" class="section-title">{isMac ? 'Menu bar icon' : 'Tray icon'}</h2>
			<Toggle
				label={isMac ? 'Keep uncoil in the menu bar when the window closes' : 'Keep uncoil in the tray when the window closes'}
				bind:checked={
					() => settings!.close_to_tray || settings!.start_in_tray,
					(v) => {
						if (settings && !settings.start_in_tray) settings.close_to_tray = v;
					}
				}
				disabled={settings.start_in_tray}
				hint={settings.start_in_tray
					? isMac
						? 'Kept on while starting in the menu bar is enabled, so closing hides the window there. Turning start in the menu bar off restores your previous choice.'
						: 'Kept on while starting in the tray is enabled, so closing hides the window there. Turning start in the tray off restores your previous choice.'
					: isMac
						? 'Closing the window hides it instead of quitting. The menu bar icon opens it again and switches the desk effect; Quit is in its menu.'
						: 'Closing the window hides it instead of quitting. The tray icon opens it again and switches the desk effect; Quit is in its menu.'}
			/>
			<Toggle
				label={isMac ? 'Start in the menu bar at login' : 'Start in the tray when Windows starts'}
				bind:checked={settings.start_in_tray}
				hint={isMac ? 'Opens hidden in the menu bar when you sign in, and stays there when you close the window.' : 'Opens hidden in the tray when you sign in, and stays there when you close the window.'}
			/>
		</section>
		<section class="card" aria-labelledby="battery-title">
			<h2 id="battery-title" class="section-title">Battery notifications</h2>
			<Toggle
				label="Tell me when a wireless device needs charging"
				bind:checked={settings.battery_notifications}
				hint={isMac ? 'Checks every 10 minutes while uncoil is open or in the menu bar. One notification at the level below, one more at 10%, and one when charging reaches 100%.' : 'Checks every 10 minutes while uncoil is open or in the tray. One notification at the level below, one more at 10%, and one when charging reaches 100%.'}
			/>
			<fieldset disabled={!settings.battery_notifications}>
				<Slider label="Warn at" min={15} max={50} step={5} bind:value={settings.battery_threshold} format={pct} ends={['15%', '50%']} disabled={!settings.battery_notifications} />
			</fieldset>
		</section>
	{:else if !error}
		<p class="hint">Loading…</p>
	{/if}
	{#if error}<p class="outcome bad" role="alert">Couldn't save these settings. {error}</p>{/if}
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
	.field {
		display: grid;
		gap: 8px;
	}
	.theme-seg {
		max-width: 300px;
	}
	fieldset {
		min-width: 0;
		margin: 0;
		padding: 0;
		border: 0;
		transition: opacity var(--t-mid) var(--ease);
	}
	fieldset:disabled {
		opacity: 0.45;
	}
	fieldset :global(.slider.disabled) {
		opacity: 1;
	}
	.hint {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.45;
		max-width: 52ch;
	}
</style>
