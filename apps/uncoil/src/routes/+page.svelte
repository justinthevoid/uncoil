<script lang="ts">
	import { onMount, untrack, type Component } from 'svelte';
	import { fade } from 'svelte/transition';
	import { Activity, BatteryMedium, ChevronDown, CircleDot, Cpu, X, Gauge, Info, Layers, Keyboard as KeyboardIcon, LayoutGrid, Lightbulb, Monitor, Mouse, Palette, RectangleHorizontal, Settings as SettingsIcon, SlidersHorizontal, SlidersVertical, Zap } from '@lucide/svelte';
	import { app, connectedIds, deskSources, flushSave, hasPendingSave, loadConfig, pollStatus, reloadConfig, retrySave, saveState, scheduleSave } from '#lib/state.svelte.ts';
	import { daemon, getAppSettings, getDesk, inTauri, onBatteryUpdated, onConfigChanged } from '#lib/api.ts';
	import { batteryFor, clearHwEffects, pipe, loadBatteries, loadDevices, shortName } from '#lib/daemon.svelte.ts';
	import { PAGES, type PageId } from '#lib/pages.ts';
	import { ms } from '#lib/motion.ts';
	import LightingView from '#lib/views/LightingView.svelte';
	import StudioView from '#lib/views/StudioView.svelte';
	import PcView from '#lib/views/PcView.svelte';
	import DevicesView from '#lib/views/DevicesView.svelte';
	import KeysView from '#lib/views/KeysView.svelte';
	import ActuationView from '#lib/views/ActuationView.svelte';
	import DialScreenView from '#lib/views/DialScreenView.svelte';
	import OnboardEffectsView from '#lib/views/OnboardEffectsView.svelte';
	import DeviceInfoView from '#lib/views/DeviceInfoView.svelte';
	import PerformanceView from '#lib/views/PerformanceView.svelte';
	import PowerView from '#lib/views/PowerView.svelte';
	import { EXPERIMENTAL, EXPERIMENTAL_TEXT } from '#lib/checks.ts';
	import SettingsView from '#lib/views/SettingsView.svelte';
	import AppSettingsView, { applyTheme } from '#lib/views/AppSettingsView.svelte';
	import EngineView from '#lib/views/EngineView.svelte';
	import AboutView from '#lib/views/AboutView.svelte';
	import type { Config, DeskDevice, DeviceInfo, DeviceKind, Feature, ProfileInfo } from '#lib/types.ts';

	type Icon = Component<{ size?: number; strokeWidth?: number }>;
	/** A page the rail can open (Keys and Buttons are one page, named for the device). */
	type RailPage = Exclude<PageId, 'buttons'>;
	type Entry = { id: RailPage; label: string; icon: Icon };
	/** A device tab: on the desk (has a layout), or only known from the engine (no lighting, e.g. most mice without RGB). */
	type Tab = { id: string; name: string; kind: DeviceKind; desk: DeskDevice | null; info: DeviceInfo | null };

	let desk = $state<DeskDevice[]>([]);
	let tab = $state<string>('desk');
	let feature = $state<RailPage>('lighting');
	const remembered = new Map<string, RailPage>();

	const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);
	const kindIcon: Record<DeviceKind, Icon> = { keyboard: KeyboardIcon, mouse: Mouse, mousemat: RectangleHorizontal, headset: Info, other: Info };
	const entry = (id: RailPage, icon: Icon, name: PageId = id): Entry => ({ id, label: PAGES[name].label, icon });
	const DESK: Entry[] = [entry('lighting', Lightbulb), entry('studio', Layers), entry('pc', Cpu), entry('devices', LayoutGrid)];
	const showPc = $derived.by(() => {
		if (!isMac) return true;
		const cfg = app.config;
		const mode = cfg?.openrgb?.mode ?? (cfg?.openrgb_hardware_rainbow ? 'hardware' : 'off');
		if (mode !== 'off') return true;
		return desk.some((d) => d.id.startsWith('openrgb:')) || (app.status?.openrgb?.devices.length ?? 0) > 0;
	});
	const deskEntries = $derived(showPc ? DESK : DESK.filter((e) => e.id !== 'pc'));
	const SETTINGS: Entry[] = [entry('app', SlidersHorizontal), entry('settings', Monitor), entry('engine', Activity), entry('about', Info)];
	/** What a device can do before the engine has said (or while it's unplugged): today's defaults per kind. */
	const DEFAULT_FEATURES: Record<DeviceKind, Feature[]> = {
		keyboard: ['keymap', 'dial', 'hw_effects'],
		mouse: ['keymap', 'hw_effects'],
		mousemat: ['hw_effects'],
		headset: [],
		other: []
	};

	/** The rail for a device, from what it supports. */
	function deviceEntries(t: Tab): Entry[] {
		const f = t.info?.features ?? DEFAULT_FEATURES[t.kind];
		const has = (x: Feature) => f.includes(x);
		const list: Entry[] = [];
		if (has('keymap')) list.push(t.kind === 'mouse' ? entry('keys', Mouse, 'buttons') : entry('keys', KeyboardIcon));
		if (has('actuation')) list.push(entry('actuation', SlidersVertical));
		if (has('dpi') || has('poll_rate') || has('scroll')) list.push(entry('performance', Gauge));
		if (has('power')) list.push(entry('power', BatteryMedium));
		if (has('dial') || has('oled')) list.push(entry('dial', CircleDot));
		if (has('hw_effects')) list.push(entry('effects', Palette));
		list.push(entry('info', Info));
		return list;
	}

	const live = (id: string) => !!app.status?.devices.some((d) => d.id === id);

	// Desk devices first (their order), then connected devices that have no place on the desk.
	const tabs = $derived.by((): Tab[] => {
		// Devices driven through OpenRGB sit on the desk but have no pages of their own (Devices lists them).
		const list: Tab[] = desk.filter((d) => !d.id.startsWith('openrgb:')).map((d) => ({ id: d.id, name: d.name, kind: d.kind, desk: d, info: pipe.devices.find((p) => p.id === d.id) ?? null }));
		for (const p of pipe.devices) if (live(p.id) && !desk.some((d) => d.id === p.id)) list.push({ id: p.id, name: p.name, kind: p.kind, desk: null, info: p });
		return list;
	});
	const entriesFor = (id: string) => {
		if (id === 'desk') return deskEntries;
		if (id === 'settings') return SETTINGS;
		const t = tabs.find((x) => x.id === id) ?? (lastActiveDevice?.id === id ? lastActiveDevice : null);
		return t ? deviceEntries(t) : [entry('info', Info)];
	};

	const liveDevice = $derived(tabs.find((d) => d.id === tab) ?? null);
	let lastActiveDevice = $state<Tab | null>(null);
	$effect(() => {
		if (liveDevice) {
			lastActiveDevice = liveDevice;
		} else if (tab === 'desk' || tab === 'settings') {
			lastActiveDevice = null;
		}
	});
	const activeDevice = $derived(liveDevice ?? (lastActiveDevice && lastActiveDevice.id === tab ? lastActiveDevice : null));
	const disconnectedDevice = $derived(tab !== 'desk' && tab !== 'settings' && !!app.status && !liveDevice && activeDevice !== null);
	const displayTabs = $derived.by((): Tab[] =>
		tab !== 'desk' && tab !== 'settings' && !liveDevice && activeDevice && !tabs.some((t) => t.id === activeDevice.id) ? [...tabs, activeDevice] : tabs
	);
	/** The open device's id alone: device pages reload when it changes, not when the tab list is rebuilt. */
	const deviceId = $derived(activeDevice?.id ?? '');
	const features = $derived(entriesFor(tab));
	const experimental = $derived(activeDevice?.info?.support === 'experimental');
	const railTitle = $derived(tab === 'desk' ? 'Whole desk' : tab === 'settings' ? 'Settings' : shortName(activeDevice?.name ?? ''));
	const needsConfig = $derived(
		feature === 'lighting' ||
			feature === 'studio' ||
			feature === 'pc' ||
			feature === 'devices' ||
			feature === 'keys' ||
			feature === 'actuation' ||
			feature === 'settings'
	);

	const shortcutHint = (slot: number) => (slot >= 1 && slot <= 9 ? (isMac ? ` (⌘${slot})` : ` (Ctrl+${slot})`) : '');
	function batteryLabel(pct: number, charging: boolean | null): string {
		return charging ? `${pct}% charging` : `${pct}% battery`;
	}
	function tabTitle(d: Tab, index: number): string {
		const bat = live(d.id) ? batteryFor(d.id) : null;
		const batText = bat && bat.battery_pct !== null ? ` · ${batteryLabel(bat.battery_pct, bat.charging)}` : '';
		const base = `${d.name}${batText}${shortcutHint(index + 2)}`;
		return d.info?.support === 'experimental' ? `${base} — ${EXPERIMENTAL}: ${EXPERIMENTAL_TEXT}` : base;
	}

	const TAB_GAP = 2;
	let tabsBarEl = $state<HTMLDivElement | null>(null);
	let tabsBarWidth = $state(0);
	let deskMeasureEl = $state<HTMLSpanElement | null>(null);
	let moreMeasureEl = $state<HTMLSpanElement | null>(null);
	let deviceMeasureEls = $state<(HTMLSpanElement | null)[]>([]);
	let measuredWidths = $state<{ desk: number; more: number; devices: Record<string, number> }>({ desk: 0, more: 0, devices: {} });
	let moreOpen = $state(false);
	let moreWrapEl = $state<HTMLDivElement | null>(null);
	let moreBtnEl = $state<HTMLButtonElement | null>(null);

	function measureTabs() {
		const devices: Record<string, number> = {};
		displayTabs.forEach((d, i) => {
			const el = deviceMeasureEls[i];
			if (el) devices[d.id] = Math.ceil(el.getBoundingClientRect().width);
		});
		measuredWidths = {
			desk: deskMeasureEl ? Math.ceil(deskMeasureEl.getBoundingClientRect().width) : 0,
			more: moreMeasureEl ? Math.ceil(moreMeasureEl.getBoundingClientRect().width) : 0,
			devices
		};
	}

	const tabSig = $derived(
		displayTabs
			.map((d) => {
				const bat = live(d.id) ? batteryFor(d.id) : null;
				const batKey = bat && bat.battery_pct !== null ? `${bat.battery_pct}${bat.charging ? 'c' : ''}` : '';
				return `${d.id}:${shortName(d.name)}:${batKey}`;
			})
			.join('|')
	);
	$effect(() => {
		tabSig;
		const raf = requestAnimationFrame(measureTabs);
		return () => cancelAnimationFrame(raf);
	});

	const tabLayout = $derived.by(() => {
		const all = displayTabs.map((d, index) => ({ tab: d, index }));
		const avail = tabsBarWidth;
		const deskW = measuredWidths.desk || 76;
		const moreW = measuredWidths.more || 92;
		const wOf = (id: string) => measuredWidths.devices[id] ?? 150;
		if (!avail || all.length === 0) return { visible: all, overflow: [] as typeof all };

		const totalNeeded = deskW + all.reduce((sum, item) => sum + TAB_GAP + wOf(item.tab.id), 0);
		if (totalNeeded <= avail) return { visible: all, overflow: [] as typeof all };

		const visibleIds = new Set<string>();
		let used = deskW + TAB_GAP + moreW;
		const activeItem = all.find((item) => item.tab.id === tab);
		if (activeItem) {
			visibleIds.add(activeItem.tab.id);
			used += TAB_GAP + wOf(activeItem.tab.id);
		}
		for (const item of all) {
			if (visibleIds.has(item.tab.id)) continue;
			const w = TAB_GAP + wOf(item.tab.id);
			if (used + w <= avail) {
				visibleIds.add(item.tab.id);
				used += w;
			} else {
				break;
			}
		}
		return {
			visible: all.filter((item) => visibleIds.has(item.tab.id)),
			overflow: all.filter((item) => !visibleIds.has(item.tab.id))
		};
	});
	$effect(() => {
		if (tabLayout.overflow.length === 0) moreOpen = false;
	});

	function openTab(id: string) {
		moreOpen = false;
		if (id === 'desk' || id === 'settings') lastActiveDevice = null;
		remembered.set(tab, feature);
		tab = id;
		const list = entriesFor(id);
		const last = remembered.get(id);
		if (last && list.some((f) => f.id === last) && !(id === 'settings' && app.loadError && last === 'settings')) {
			feature = last;
		} else if (id === 'settings' && app.loadError) {
			feature = 'app';
		} else {
			feature = list[0].id;
		}
	}
	function openEngine() {
		moreOpen = false;
		if (tab !== 'settings') openTab('settings');
		feature = 'engine';
	}
	// The engine's device list can arrive after a tab is open; keep the page on something the rail offers.
	$effect(() => {
		if (!features.some((f) => f.id === feature)) feature = features[0].id;
	});

	// Only fall back to Desk if there is no active device metadata left to keep mounted.
	$effect(() => {
		if (tab !== 'desk' && tab !== 'settings' && !activeDevice) openTab('desk');
	});

	// Keep pipe.devices and cached battery readings in sync with hot-plug/unplug and daemon restarts.
	const connKey = $derived(`${app.status ? '1' : '0'}:${connectedIds().join(',')}`);
	$effect(() => {
		connKey;
		if (!app.statusKnown) return;
		if (!app.status) {
			pipe.devices = [];
			pipe.batteries = [];
			pipe.loaded = true;
			pipe.unreachable = true;
			return;
		}
		untrack(() => {
			loadDevices();
			loadBatteries();
		});
	});

	// The selected device's onboard profiles, for the rail note.
	let profile = $state<{ id: string; info: ProfileInfo } | null>(null);
	$effect(() => {
		const id = liveDevice?.id;
		if (!id || !pipe.devices.find((d) => d.id === id)?.features.includes('profiles')) return;
		daemon<ProfileInfo>('profile.list', id)
			.then((info) => (profile = { id, info }))
			.catch(() => (profile = null));
	});
	const profileText = $derived.by(() => {
		if (!profile || profile.id !== activeDevice?.id) return '';
		const { active, count, max } = profile.info;
		return active !== null ? `Profile ${active} of ${max} slots (${count} in use).` : `Active profile unknown · ${count} of ${max} slots in use.`;
	});

	// The desk (and so the device tabs) follows what is connected: experimental devices with a layout join it.
	const deskKey = $derived(deskSources().key);
	// Only the placements change the desk: tracking the whole config refetched it on every slider step.
	const placements = $derived(app.config ? JSON.stringify(app.config.desk ?? {}) : '');
	$effect(() => {
		deskKey;
		if (!placements) return;
		// Read the sources untracked: they read app.status, which the 2 s poll replaces, and re-running here
		// rebuilds every tab's device object, so the open device page reloaded and lost unsaved edits.
		const src = untrack(deskSources);
		const config = untrack(() => $state.snapshot(app.config)) as Config;
		getDesk(config, src.connected, src.external).then((d) => (desk = d));
	});

	onMount(() => {
		let alive = true;
		loadDevices();
		loadConfig();
		getAppSettings()
			.then((s) => applyTheme(s.theme ?? 'system'))
			.catch(() => {});
		pollStatus();
		const id = setInterval(pollStatus, 2000);
		const ro = tabsBarEl ? new ResizeObserver(([entry]) => (tabsBarWidth = entry.contentRect.width)) : null;
		if (ro && tabsBarEl) ro.observe(tabsBarEl);
		measureTabs();
		document.fonts?.ready.then(() => {
			if (alive) measureTabs();
		});
		const onUnload = () => {
			void flushSave();
		};
		const onOpenEngine = () => openEngine();
		window.addEventListener('pagehide', onUnload);
		window.addEventListener('beforeunload', onUnload);
		window.addEventListener('uncoil:open-engine', onOpenEngine);
		// The tray's effect menu edits config.json; preserve dirty edits instead of overwriting them.
		let unlistenConfig: (() => void) | undefined;
		onConfigChanged(() => {
			clearHwEffects();
			if (hasPendingSave() || app.saveConflict) {
				app.saveConflict = true;
				app.saveError = 'config.json was changed outside the app. Keep your changes or reload the file.';
				saveState.status = 'conflict';
				return;
			}
			void reloadConfig({ onlyIfClean: true });
		}).then((u) => {
			if (alive) unlistenConfig = u;
			else u();
		});
		let unlistenBattery: (() => void) | undefined;
		onBatteryUpdated(() => {
			if (app.status) void loadBatteries();
		}).then((u) => {
			if (alive) unlistenBattery = u;
			else u();
		});
		let unlistenFlush: (() => void) | undefined;
		if (inTauri) {
			Promise.all([import('@tauri-apps/api/event'), import('@tauri-apps/api/core')]).then(([{ listen }, { invoke }]) => {
				if (!alive) return;
				listen('flush-save', async () => {
					await invoke('ack_close').catch(() => {});
					const ok = await flushSave();
					await invoke('finish_close', { allow: ok }).catch(() => {});
				}).then((u) => {
					if (alive) unlistenFlush = u;
					else u();
				});
			});
		}
		return () => {
			alive = false;
			clearInterval(id);
			ro?.disconnect();
			window.removeEventListener('pagehide', onUnload);
			window.removeEventListener('beforeunload', onUnload);
			window.removeEventListener('uncoil:open-engine', onOpenEngine);
			unlistenConfig?.();
			unlistenBattery?.();
			unlistenFlush?.();
		};
	});

	// Other programs driving the same devices (Synapse, SignalRGB…): a notice until dismissed for this session.
	let dismissed = $state<string[]>([]);
	const conflicts = $derived((app.status?.conflicts ?? []).filter((c) => !dismissed.includes(c.app)));

	// Persist every edit (debounced). Use a plain tracker + untrack() so saveState/saveError changes never loop.
	let lastScheduledJson = '';
	$effect(() => {
		if (!app.config || !saveState.savedJson) {
			lastScheduledJson = '';
			return;
		}
		const json = JSON.stringify(app.config);
		if (json === lastScheduledJson) return;
		lastScheduledJson = json;
		untrack(() => scheduleSave(JSON.parse(json) as Config));
	});

	const mb = (b: number) => `${(b / 1048576).toFixed(1)} MB`;
	const engine = $derived.by(() => {
		if (!app.statusKnown) return { state: 'checking', status: 'Checking the engine…', short: '…', metrics: '' };
		const s = app.status;
		if (!s) return { state: 'stopped', status: 'Engine not running', short: 'Engine off', metrics: '' };
		return {
			state: 'running',
			status: 'Engine running',
			short: 'Running',
			metrics: s.memory_bytes ? `${mb(s.memory_bytes)} · ${s.cpu_percent.toFixed(1)}% CPU` : ''
		};
	});

	function onpointerdown(e: PointerEvent) {
		if (moreOpen && moreWrapEl && !moreWrapEl.contains(e.target as Node)) {
			moreOpen = false;
		}
	}

	// Escape closes the overflow menu; Cmd/Ctrl+1..9 switch top tabs; Cmd/Ctrl+, opens settings.
	function onkeydown(e: KeyboardEvent) {
		if (e.key === 'Escape' && moreOpen) {
			moreOpen = false;
			moreBtnEl?.focus();
			e.preventDefault();
			return;
		}
		const mod = isMac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
		if (!mod || e.altKey) return;
		if (e.key === ',') {
			openTab('settings');
			e.preventDefault();
			return;
		}
		const n = Number(e.key);
		const ids = ['desk', ...displayTabs.map((d) => d.id)];
		if (n >= 1 && n <= ids.length) {
			openTab(ids[n - 1]);
			e.preventDefault();
		}
	}
</script>

<svelte:window {onkeydown} {onpointerdown} />

<div class="app">
	<header class="top">
		<div class="brand">
			<svg viewBox="0 0 24 24" width="18" height="18" aria-hidden="true"><path d="M12 12a2 2 0 1 1 2-2 4 4 0 1 1-4-4 6 6 0 1 1-6 6 8 8 0 1 1 8 8" /></svg>
			<span>uncoil</span>
		</div>
		<div class="tabs-bar" bind:this={tabsBarEl}>
			<nav class="tabs" aria-label="Desk and devices">
				<button type="button" class="tab" aria-current={tab === 'desk' ? 'page' : undefined} title={isMac ? 'Desk (⌘1)' : 'Desk (Ctrl+1)'} onclick={() => openTab('desk')}>
					<LayoutGrid size={16} strokeWidth={1.75} />Desk
				</button>
				{#each tabLayout.visible as item (item.tab.id)}
					{@const d = item.tab}
					{@const Icon = kindIcon[d.kind]}
					{@const bat = live(d.id) ? batteryFor(d.id) : null}
					<button type="button" class="tab" aria-current={tab === d.id ? 'page' : undefined} title={tabTitle(d, item.index)} onclick={() => openTab(d.id)}>
						<Icon size={16} strokeWidth={1.75} /><span class="tab-name">{shortName(d.name)}</span>
						{#if bat && bat.battery_pct !== null}
							<span class="bat num" class:low={bat.battery_pct < 20 && bat.charging !== true} aria-label={batteryLabel(bat.battery_pct, bat.charging)}>
								{#if bat.charging === true}<Zap size={10} strokeWidth={2.2} aria-hidden="true" />{/if}{bat.battery_pct}%
							</span>
						{/if}
						<span class="dot" class:on={live(d.id)} class:unknown={!app.status} aria-label={!app.status ? 'Engine not running' : live(d.id) ? 'Connected' : 'Not connected'}></span>
					</button>
				{/each}
			</nav>
			{#if tabLayout.overflow.length > 0}
				<div class="more-wrap" bind:this={moreWrapEl}>
					<button
						bind:this={moreBtnEl}
						type="button"
						class="tab more-btn"
						aria-expanded={moreOpen}
						aria-controls="more-devices-menu"
						aria-label="More devices ({tabLayout.overflow.length})"
						title="More devices"
						onclick={() => (moreOpen = !moreOpen)}
					>
						<span>More ({tabLayout.overflow.length})</span><ChevronDown size={14} strokeWidth={1.75} />
					</button>
					{#if moreOpen}
						<div id="more-devices-menu" class="more-menu" aria-label="More devices">
							{#each tabLayout.overflow as item (item.tab.id)}
								{@const d = item.tab}
								{@const Icon = kindIcon[d.kind]}
								{@const bat = live(d.id) ? batteryFor(d.id) : null}
								{@const hint = shortcutHint(item.index + 2).trim()}
								<button type="button" class="more-item" title={tabTitle(d, item.index)} onclick={() => openTab(d.id)}>
									<Icon size={16} strokeWidth={1.75} />
									<span class="tab-name">{shortName(d.name)}</span>
									{#if bat && bat.battery_pct !== null}
										<span class="bat num" class:low={bat.battery_pct < 20 && bat.charging !== true} aria-label={batteryLabel(bat.battery_pct, bat.charging)}>
											{#if bat.charging === true}<Zap size={10} strokeWidth={2.2} aria-hidden="true" />{/if}{bat.battery_pct}%
										</span>
									{/if}
									{#if hint}<span class="shortcut">{hint}</span>{/if}
									<span class="dot" class:on={live(d.id)} class:unknown={!app.status} aria-label={!app.status ? 'Engine not running' : live(d.id) ? 'Connected' : 'Not connected'}></span>
								</button>
							{/each}
						</div>
					{/if}
				</div>
			{/if}
		</div>
		<div class="tab-measure" aria-hidden="true">
			<span class="tab" bind:this={deskMeasureEl}><LayoutGrid size={16} strokeWidth={1.75} />Desk</span>
			<span class="tab more-btn" bind:this={moreMeasureEl}><span>More (9)</span><ChevronDown size={14} strokeWidth={1.75} /></span>
			{#each displayTabs as d, i (d.id)}
				{@const Icon = kindIcon[d.kind]}
				{@const bat = live(d.id) ? batteryFor(d.id) : null}
				<span class="tab" bind:this={deviceMeasureEls[i]}>
					<Icon size={16} strokeWidth={1.75} /><span>{shortName(d.name)}</span>
					{#if bat && bat.battery_pct !== null}
						<span class="bat num">
							{#if bat.charging === true}<Zap size={10} strokeWidth={2.2} aria-hidden="true" />{/if}{bat.battery_pct}%
						</span>
					{/if}
					<span class="dot"></span>
				</span>
			{/each}
		</div>
		<div class="right">
			<button
				type="button"
				class="engine"
				aria-current={tab === 'settings' && feature === 'engine' ? 'page' : undefined}
				title="Open engine diagnostics"
				onclick={openEngine}
			>
				<span class="dot" class:on={engine.state === 'running'} class:warn={engine.state === 'stopped'} aria-hidden="true"></span>
				<span aria-live="polite" aria-atomic="true">
					<span class="long">{engine.status}</span>
					<span class="short">{engine.short}</span>
				</span>
				{#if engine.metrics}<span class="long num">· {engine.metrics}</span>{/if}
			</button>
			<button type="button" class="iconbtn" aria-label="Settings" aria-pressed={tab === 'settings'} title={isMac ? 'Settings (⌘,)' : 'Settings (Ctrl+,)'} onclick={() => openTab('settings')}>
				<SettingsIcon size={17} strokeWidth={1.75} />
			</button>
		</div>
	</header>

	{#if conflicts.length}
		<div class="conflicts" role="status" aria-label="Other programs driving your devices">
			{#each conflicts as c (c.app)}
				<p class="conflict">
					<span class="dot warn" aria-hidden="true"></span><span>{c.detail}</span>
					<button type="button" class="dismiss" aria-label="Dismiss the notice about {c.app}" title="Dismiss until uncoil restarts" onclick={() => (dismissed = [...dismissed, c.app])}><X size={15} strokeWidth={1.75} /></button>
				</p>
			{/each}
		</div>
	{/if}

	<nav class="rail" aria-label="{railTitle} features">
		<p class="rail-title">{railTitle}</p>
		{#each features as f (f.id)}
			{@const Icon = f.icon}
			<button type="button" aria-current={feature === f.id ? 'page' : undefined} onclick={() => (feature = f.id)}>
				<Icon size={16} strokeWidth={1.75} /><span class="rail-label">{f.label}</span>
			</button>
		{/each}
		{#if app.saveError}
			<div class="save-error" role="alert">
				<p class="selectable">{app.saveConflict ? 'Settings changed outside uncoil.' : "Couldn't save settings."} {app.saveError}</p>
				<div class="save-error-actions">
					<button type="button" class="btn-quiet" disabled={saveState.saving} onclick={() => void retrySave()}>{app.saveConflict ? 'Keep mine' : 'Retry'}</button>
					<button type="button" class="btn-quiet" disabled={saveState.saving} onclick={() => void reloadConfig()}>Reload</button>
				</div>
			</div>
		{/if}
		{#if engine.state === 'stopped'}
			<p class="rail-note">The engine isn't running. Lighting changes are saved and apply when it starts.</p>
		{:else if disconnectedDevice && activeDevice}
			<p class="rail-note">Waiting for {shortName(activeDevice.name)} to reconnect. Controls stay paused until it returns.</p>
		{:else if activeDevice && experimental}
			<p class="rail-note"><b>{EXPERIMENTAL}.</b> {EXPERIMENTAL_TEXT} Device info has the checks and a link to tell us how it went.</p>
		{:else if activeDevice && profileText}
			<p class="rail-note"><b>{profileText}</b></p>
		{/if}
	</nav>

	<main>
		{#if disconnectedDevice && activeDevice}
			<div class="disconnect-banner" role="status">
				<span class="dot warn" aria-hidden="true"></span>
				<span><b>{shortName(activeDevice.name)}</b> — Disconnected — waiting for reconnection</span>
				<button type="button" class="btn-quiet" onclick={() => openTab('desk')}>Return to Desk</button>
			</div>
		{/if}
		{#if needsConfig && app.loadError}
			<div class="load-error" role="alert">
				<p class="note err selectable">Couldn't read your settings: {app.loadError}</p>
				<div class="load-error-actions">
					<button
						type="button"
						class="btn-quiet"
						onclick={() => void reloadConfig()}>Try again</button
					>
					{#if feature !== 'app'}
						<button
							type="button"
							class="btn-quiet"
							onclick={() => {
								openTab('settings');
								feature = 'app';
							}}>Open {PAGES.app.label}</button
						>
					{/if}
					{#if feature !== 'engine'}
						<button type="button" class="btn-quiet" onclick={openEngine}>Open Engine diagnostics</button>
					{/if}
				</div>
			</div>
		{:else if needsConfig && !app.config}
			<p class="note">Loading settings…</p>
		{:else}
			{#key `${tab}/${feature}`}
				<div class="view" class:disconnected={disconnectedDevice} inert={disconnectedDevice || undefined} in:fade={{ duration: ms(160) }}>
					{#if feature === 'lighting' && app.config}
						<LightingView config={app.config} onstudio={() => (feature = 'studio')} />
					{:else if feature === 'studio' && app.config}
						<StudioView config={app.config} />
					{:else if feature === 'pc' && app.config}
						<PcView config={app.config} onopensettings={() => { openTab('settings'); feature = 'settings'; }} />
					{:else if feature === 'devices' && app.config}
						<DevicesView config={app.config} onopen={openTab} />
					{:else if feature === 'keys' && activeDevice && app.config}
						<KeysView config={app.config} {deviceId} />
					{:else if feature === 'actuation' && activeDevice && app.config}
						<ActuationView config={app.config} {deviceId} />
					{:else if feature === 'performance' && activeDevice}
						<PerformanceView {deviceId} />
					{:else if feature === 'power' && activeDevice}
						<PowerView {deviceId} />
					{:else if feature === 'dial' && activeDevice}
						<DialScreenView {deviceId} />
					{:else if feature === 'effects' && activeDevice}
						<OnboardEffectsView {deviceId} />
					{:else if feature === 'info' && activeDevice}
						<DeviceInfoView device={{ id: activeDevice.id, name: activeDevice.name, kind: activeDevice.kind }} desk={activeDevice.desk} />
					{:else if feature === 'settings' && app.config}
						<SettingsView config={app.config} onopenpc={() => { openTab('desk'); feature = 'pc'; }} />
					{:else if feature === 'engine'}
						<EngineView
							dismissedConflicts={dismissed}
							ondismissconflict={(a) => {
								if (!dismissed.includes(a)) dismissed = [...dismissed, a];
							}}
							onrestoreconflict={(a) => (dismissed = dismissed.filter((x) => x !== a))}
						/>
					{:else if feature === 'app'}
						<AppSettingsView />
					{:else if feature === 'about'}
						<AboutView />
					{/if}
				</div>
			{/key}
		{/if}
	</main>
</div>

<style>
	.app {
		display: grid;
		grid-template-rows: 52px auto 1fr;
		grid-template-columns: 208px 1fr;
		grid-template-areas: 'top top' 'notice notice' 'rail main';
		height: 100vh;
	}
	.top {
		grid-area: top;
		display: flex;
		align-items: center;
		gap: 6px;
		padding: 0 12px 0 16px;
		border-bottom: var(--hair);
		background: var(--color-raised);
	}
	.brand {
		display: flex;
		align-items: center;
		gap: 8px;
		width: 180px;
		font-family: var(--font-display);
		font-size: 15px;
		font-weight: 650;
	}
	.brand svg {
		fill: none;
		stroke: currentColor;
		stroke-width: 1.8;
	}
	.tabs-bar {
		display: flex;
		align-items: center;
		gap: 2px;
		flex: 1 1 0;
		min-width: 0;
	}
	.tabs {
		display: flex;
		align-items: center;
		gap: 2px;
		min-width: 0;
		overflow: hidden;
	}
	.more-wrap {
		position: relative;
		flex: none;
	}
	.more-btn {
		flex: none;
		gap: 6px;
	}
	.more-menu {
		position: absolute;
		top: calc(100% + 6px);
		right: 0;
		z-index: 40;
		display: grid;
		gap: 2px;
		min-width: 240px;
		max-width: 340px;
		padding: 4px;
		border: var(--hair-strong);
		border-radius: var(--radius);
		background: var(--color-surface);
		box-shadow: var(--shadow-pop);
	}
	.more-item {
		display: flex;
		align-items: center;
		gap: 8px;
		height: 34px;
		padding: 0 10px;
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		color: var(--color-ink-2);
		font-weight: 500;
		text-align: left;
		white-space: nowrap;
	}
	.more-item:hover {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.more-item :global(svg),
	.more-item .dot {
		flex: none;
	}
	.more-item .tab-name {
		flex: 1 1 auto;
	}
	.more-item .shortcut {
		color: var(--color-ink-3);
		font-size: 11.5px;
		font-weight: 400;
	}
	.tab-measure {
		position: fixed;
		top: -9999px;
		left: 0;
		display: flex;
		gap: 2px;
		visibility: hidden;
		pointer-events: none;
	}
	.tab-name {
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.tab {
		display: flex;
		align-items: center;
		gap: 8px;
		height: 34px;
		padding: 0 12px;
		border: 0;
		border-radius: var(--radius);
		background: none;
		color: var(--color-ink-3);
		font-weight: 500;
		white-space: nowrap;
		min-width: 0;
		flex: 0 1 auto;
		transition:
			background-color var(--t-mid) var(--ease),
			color var(--t-mid) var(--ease);
	}
	.tab :global(svg),
	.tab .dot {
		flex: none;
	}
	.tab:hover {
		color: var(--color-ink);
	}
	.tab[aria-current='page'] {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.bat {
		display: inline-flex;
		align-items: center;
		gap: 2px;
		flex: none;
		height: 18px;
		padding: 0 5px;
		border: var(--hair);
		border-radius: var(--radius-sm);
		background: var(--color-surface);
		color: var(--color-ink-2);
		font-size: 11px;
		font-weight: 500;
		line-height: 1;
	}
	.bat.low {
		border-color: var(--color-warn);
		color: var(--color-warn);
		font-weight: 600;
	}
	.dot {
		width: 7px;
		height: 7px;
		border-radius: 50%;
		background: transparent;
		border: 1.5px solid var(--color-ink-3);
		flex: none;
	}
	.dot.on {
		background: var(--color-ok);
		border-color: var(--color-ok);
	}
	.dot.warn {
		background: var(--color-warn);
		border-color: var(--color-warn);
	}
	.dot.unknown {
		background: transparent;
		border: 1.5px dashed var(--color-ink-3);
		box-shadow: none;
	}
	.right {
		display: flex;
		align-items: center;
		gap: 10px;
		margin-left: auto;
	}
	.engine {
		display: flex;
		align-items: center;
		gap: 6px;
		height: 30px;
		padding: 0 9px;
		border: 1px solid transparent;
		border-radius: var(--radius);
		background: none;
		color: var(--color-ink-3);
		font-size: 12px;
		white-space: nowrap;
		transition:
			background-color var(--t-mid) var(--ease),
			border-color var(--t-mid) var(--ease),
			color var(--t-mid) var(--ease);
	}
	.engine:hover {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.engine[aria-current='page'] {
		background: var(--color-surface-2);
		border-color: var(--color-seam-2);
		color: var(--color-ink);
	}
	.iconbtn {
		display: grid;
		place-items: center;
		width: 32px;
		height: 32px;
		border: 0;
		border-radius: var(--radius);
		background: none;
		color: var(--color-ink-3);
	}
	.iconbtn:hover,
	.iconbtn[aria-pressed='true'] {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.conflicts {
		grid-area: notice;
		display: grid;
		border-bottom: var(--hair);
		background: var(--color-surface);
	}
	.conflict {
		display: flex;
		align-items: center;
		gap: 10px;
		margin: 0;
		padding: 6px 12px 6px 18px;
		color: var(--color-ink-2);
		font-size: 13px;
		line-height: 1.45;
	}
	.conflict + .conflict {
		border-top: var(--hair);
	}
	.conflict > span:nth-child(2) {
		margin-right: auto;
	}
	.dismiss {
		display: grid;
		place-items: center;
		width: 28px;
		height: 28px;
		flex: none;
		border: 0;
		border-radius: var(--radius);
		background: none;
		color: var(--color-ink-3);
	}
	.dismiss:hover {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.rail {
		grid-area: rail;
		display: flex;
		flex-direction: column;
		gap: 2px;
		padding: 14px 10px;
		border-right: var(--hair);
		background: var(--color-raised);
	}
	.rail-title {
		margin: 2px 10px 8px;
		color: var(--color-ink-3);
		font-size: 12px;
		font-weight: 500;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.rail button {
		display: flex;
		align-items: center;
		gap: 10px;
		height: 34px;
		padding: 0 10px;
		border: 0;
		border-radius: var(--radius);
		background: none;
		color: var(--color-ink-2);
		font-weight: 500;
		text-align: left;
		min-width: 0;
		transition:
			background-color var(--t-mid) var(--ease),
			color var(--t-mid) var(--ease);
	}
	.rail button :global(svg) {
		flex: none;
	}
	.rail-label {
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.rail button:hover {
		color: var(--color-ink);
	}
	.rail button[aria-current='page'] {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.rail-note,
	.save-error {
		margin: auto 6px 0;
		padding: 10px;
		border-radius: var(--radius);
		background: var(--color-surface);
		border: var(--hair);
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.45;
	}
	.save-error {
		display: grid;
		gap: 8px;
		color: var(--color-warn);
		overflow-wrap: anywhere;
	}
	.save-error p {
		margin: 0;
	}
	.save-error-actions {
		display: flex;
		gap: 6px;
		flex-wrap: wrap;
	}
	.rail .save-error-actions button {
		height: 28px;
		padding: 0 10px;
		border: 1px solid var(--color-seam-2);
		background: transparent;
		color: var(--color-ink);
		font-size: 12px;
	}
	.rail .save-error-actions button:hover:not(:disabled) {
		background: var(--color-surface-2);
	}
	.save-error + .rail-note {
		margin-top: 8px;
	}
	.rail-note b {
		color: var(--color-ink-2);
		font-weight: 600;
	}
	main {
		grid-area: main;
		display: flex;
		flex-direction: column;
		min-width: 0;
		min-height: 0;
		overflow: hidden;
	}
	.disconnect-banner {
		display: flex;
		align-items: center;
		gap: 10px;
		flex: none;
		padding: 8px 16px;
		border-bottom: var(--hair);
		background: var(--color-surface);
		color: var(--color-ink-2);
		font-size: 13px;
	}
	.disconnect-banner > span:nth-child(2) {
		margin-right: auto;
	}
	.disconnect-banner b {
		color: var(--color-ink);
		font-weight: 600;
	}
	.view {
		flex: 1 1 0;
		min-height: 0;
		container: view / inline-size;
		overflow: auto;
	}
	.view.disconnected {
		opacity: 0.55;
		pointer-events: none;
		user-select: none;
	}
	.load-error {
		display: grid;
		justify-items: start;
		gap: 12px;
		margin: 24px;
		max-width: 680px;
	}
	.load-error .note {
		margin: 0;
	}
	.load-error-actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
	.note {
		margin: 24px;
		color: var(--color-ink-3);
	}
	.err {
		color: var(--color-warn);
		overflow-wrap: anywhere;
	}
	.short {
		display: none;
	}
	@media (max-width: 1200px) {
		.app {
			grid-template-columns: 164px 1fr;
		}
		.brand {
			width: auto;
			margin-right: 10px;
		}
		.rail {
			padding: 12px 6px;
		}
		.rail-title {
			margin: 2px 8px 6px;
		}
		.rail button {
			gap: 8px;
			padding: 0 8px;
			font-size: 12.5px;
		}
		.rail-note,
		.save-error {
			margin-left: 2px;
			margin-right: 2px;
			padding: 8px;
		}
	}
	@media (max-width: 1180px) {
		.long {
			display: none;
		}
		.short {
			display: inline;
		}
	}
</style>
