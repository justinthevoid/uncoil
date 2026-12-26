<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { fade } from 'svelte/transition';
	import { ArrowDown, ArrowUp, Copy, Eye, EyeOff, GripVertical, Paintbrush, Pencil, Plus, Redo2, Trash2, Undo2 } from '@lucide/svelte';
	import { ms } from '#lib/motion.ts';
	import Workspace from '#lib/components/Workspace.svelte';
	import { pageTitle } from '#lib/pages.ts';
	import { shortName } from '#lib/daemon.svelte.ts';
	import DeskPreview, { type Hit } from '#lib/components/DeskPreview.svelte';
	import EffectSettings from '#lib/components/EffectSettings.svelte';
	import Segmented from '#lib/components/Segmented.svelte';
	import Slider from '#lib/components/Slider.svelte';
	import Toggle from '#lib/components/Toggle.svelte';
	import { EFFECTS, effectInfo, swatchFor, type LayerKind } from '#lib/effects.ts';
	import { createPreview } from '#lib/preview.svelte.ts';
	import { moveOnDesk, resetDesk } from '#lib/desk.ts';
	import {
		app,
		canRedo,
		canUndo,
		installConfigUndoShortcuts,
		installFlushOnUnload,
		recordConfigChange,
		redoConfig,
		undoConfig
	} from '#lib/state.svelte.ts';
	import { createEditableEffect, disconnectedDeviceLabel } from '#lib/zones.svelte.ts';
	import { MAX_STUDIO_LAYERS } from '#lib/scenes.ts';
	import {
		KEY_GROUP_PRESETS,
		allLightsOf,
		coverage as coverageOf,
		hasLight,
		invertLights,
		lightsForPreset,
		lightsOf,
		markedOf,
		paint,
		paintMany,
		type Light
	} from '#lib/masks.ts';
	import type { Config, LayerEffect, Mask, StudioEffect, StudioLayer } from '#lib/types.ts';

	let { config }: { config: Config } = $props();
	const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);

	// Ephemeral UI identity and stashes per layer object (never adds serialized fields to StudioLayer).
	const layerKeys = new WeakMap<StudioLayer, string>();
	const rememberedEffects = new WeakMap<StudioLayer, Map<LayerKind, LayerEffect>>();
	const rememberedMasks = new WeakMap<StudioLayer, { devices?: string[]; lights?: Light[] }>();
	let nextLayerKey = 1;
	function layerKey(l: StudioLayer): string {
		let k = layerKeys.get(l);
		if (!k) {
			k = `layer-${nextLayerKey++}`;
			layerKeys.set(l, k);
		}
		return k;
	}

	const studio = $derived(config.effect.kind === 'studio' ? (config.effect as StudioEffect) : null);
	let soloKey = $state<string | null>(null);
	const soloLayer = $derived(studio && soloKey ? (studio.layers.find((l) => layerKey(l) === soloKey) ?? null) : null);

	$effect(() => {
		if (soloKey && !soloLayer) soloKey = null;
	});

	const previewConfig = $derived.by((): Config => {
		const base: Config = {
			effect: config.effect,
			brightness: config.brightness,
			saturation: config.saturation,
			fps: config.fps,
			display: config.display,
			desk: config.desk,
			openrgb_hardware_rainbow: config.openrgb_hardware_rainbow,
			openrgb: config.openrgb
		};
		if (!soloLayer || !studio) return base;
		return { ...base, effect: { kind: 'studio', layers: [{ ...soloLayer, enabled: true }] } };
	});

	const preview = createPreview(() => previewConfig);
	onMount(() => {
		const stopPreview = preview.start();
		const stopShortcuts = installConfigUndoShortcuts();
		const stopUnload = installFlushOnUnload();
		return () => {
			stopPreview();
			stopShortcuts();
			stopUnload();
		};
	});

	let selectedKey = $state<string | null>(null);
	let lastSelectedIndex = 0;

	const selectedIndex = $derived.by(() => {
		if (!studio || studio.layers.length === 0) return -1;
		if (selectedKey) {
			const idx = studio.layers.findIndex((l) => layerKey(l) === selectedKey);
			if (idx !== -1) return idx;
		}
		return Math.max(0, Math.min(lastSelectedIndex, studio.layers.length - 1));
	});
	const layer = $derived(studio && selectedIndex >= 0 ? studio.layers[selectedIndex] : null);
	const activeLayerKey = $derived(layer ? layerKey(layer) : null);

	$effect(() => {
		if (!layer || selectedIndex < 0) return;
		lastSelectedIndex = selectedIndex;
		const key = layerKey(layer);
		if (selectedKey !== key) selectedKey = key;
	});

	function begin(fromCurrent: boolean) {
		recordConfigChange();
		const base: LayerEffect =
			fromCurrent && config.effect.kind !== 'studio' ? (structuredClone($state.snapshot(config.effect)) as LayerEffect) : { kind: 'off' };
		config.effect = {
			kind: 'studio',
			layers: [{ name: fromCurrent ? (effectInfo(base.kind)?.label ?? 'Base') : 'Base', enabled: true, opacity: 1, effect: base, mask: { kind: 'all' } }]
		};
		selectedKey = layerKey(config.effect.layers[0]);
		lastSelectedIndex = 0;
	}

	let adding = $state(false);
	function addLayer(kind: LayerKind, painted = false) {
		if (!studio || studio.layers.length >= MAX_STUDIO_LAYERS) {
			adding = false;
			return;
		}
		recordConfigChange();
		const l: StudioLayer = {
			name: painted ? 'Painted lights' : (effectInfo(kind)?.label ?? 'Layer'),
			enabled: true,
			opacity: 1,
			effect: effectInfo(kind)!.make(),
			mask: painted ? { kind: 'lights', lights: [] } : { kind: 'all' }
		};
		studio.layers.push(l);
		// Read back the reactive proxy stored in `studio.layers` so the WeakMap key matches.
		const addedIdx = studio.layers.length - 1;
		selectedKey = layerKey(studio.layers[addedIdx]);
		lastSelectedIndex = addedIdx;
		adding = false;
	}
	function move(i: number, d: -1 | 1) {
		if (!studio) return;
		const j = i + d;
		if (j < 0 || j >= studio.layers.length) return;
		recordConfigChange();
		const [l] = studio.layers.splice(i, 1);
		studio.layers.splice(j, 0, l);
		// Keep `selectedKey` untouched so moving any layer preserves the selected layer.
	}
	function duplicate(i: number) {
		if (!studio || studio.layers.length >= MAX_STUDIO_LAYERS || i < 0 || i >= studio.layers.length) return;
		recordConfigChange();
		const orig = studio.layers[i];
		const clone = structuredClone($state.snapshot(orig)) as StudioLayer;
		clone.name = `${orig.name} copy`;
		const insertAt = i + 1;
		studio.layers.splice(insertAt, 0, clone);
		selectedKey = layerKey(studio.layers[insertAt]);
		lastSelectedIndex = insertAt;
	}
	function remove(i: number) {
		if (!studio || studio.layers.length <= 1) return;
		recordConfigChange();
		const removedKey = layerKey(studio.layers[i]);
		const deletingSelected = removedKey === selectedKey;
		if (removedKey === soloKey) soloKey = null;
		if (removedKey === editingKey) editingKey = null;
		studio.layers.splice(i, 1);
		if (deletingSelected) {
			const nextIdx = Math.max(0, Math.min(i, studio.layers.length - 1));
			selectedKey = layerKey(studio.layers[nextIdx]);
			lastSelectedIndex = nextIdx;
		}
	}

	// ---- inline rename -----------------------------------------------------------------------------
	let editingKey = $state<string | null>(null);
	let editingName = $state('');
	let renameInputEl = $state<HTMLInputElement | null>(null);

	$effect(() => {
		if (editingKey && (!studio || !studio.layers.some((l) => layerKey(l) === editingKey))) {
			editingKey = null;
		}
	});

	function startRename(l: StudioLayer, key: string) {
		editingKey = key;
		editingName = l.name;
		tick().then(() => {
			renameInputEl?.focus();
			renameInputEl?.select();
		});
	}
	function commitRename(l: StudioLayer, key: string) {
		if (editingKey !== key) return;
		const next = editingName.trim();
		editingKey = null;
		if (next && next !== l.name) {
			recordConfigChange();
			l.name = next;
		}
	}
	function cancelRename() {
		editingKey = null;
	}

	// ---- drag-to-reorder ---------------------------------------------------------------------------
	let dragState = $state<{ fromDisplay: number; key: string; targetSlot: number } | null>(null);
	let rowEls: (HTMLLIElement | null)[] = [];

	function startLayerDrag(e: PointerEvent, displayIdx: number, key: string) {
		if (!studio || studio.layers.length <= 1 || editingKey === key || e.button !== 0) return;
		e.stopPropagation();
		(e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
		dragState = { fromDisplay: displayIdx, key, targetSlot: displayIdx };
	}
	function moveLayerDrag(e: PointerEvent) {
		if (!dragState || !studio) return;
		const count = displayOrder.length;
		let slot = count;
		for (let i = 0; i < count; i++) {
			const el = rowEls[i];
			if (!el) continue;
			const rect = el.getBoundingClientRect();
			if (e.clientY <= rect.top + rect.height / 2) {
				slot = i;
				break;
			}
		}
		dragState.targetSlot = slot;
	}
	function endLayerDrag() {
		if (!dragState || !studio) {
			dragState = null;
			return;
		}
		const { fromDisplay, targetSlot } = dragState;
		dragState = null;
		if (targetSlot === fromDisplay || targetSlot === fromDisplay + 1) return;
		const n = studio.layers.length;
		const toDisplay = targetSlot > fromDisplay ? targetSlot - 1 : targetSlot;
		const fromStore = n - 1 - fromDisplay;
		const toStore = n - 1 - toDisplay;
		if (fromStore === toStore || fromStore < 0 || fromStore >= n || toStore < 0 || toStore >= n) return;
		recordConfigChange();
		const [moved] = studio.layers.splice(fromStore, 1);
		studio.layers.splice(toStore, 0, moved);
	}
	function cancelLayerDrag() {
		dragState = null;
	}

	// ---- device names & masks ----------------------------------------------------------------------
	const PC = 'openrgb:';
	const liveIds = $derived(new Set(app.status?.devices.map((d) => d.id) ?? []));
	const away = $derived(new Set(app.status ? preview.state.desk.filter((d) => !liveIds.has(d.id) && !d.id.startsWith(PC)).map((d) => d.id) : []));

	const deviceName = (id: string) => {
		const deskDev = preview.state.desk.find((d) => d.id === id);
		if (deskDev) return away.has(id) ? `${shortName(deskDev.name)} (disconnected)` : shortName(deskDev.name);
		const liveDev = app.status?.devices.find((d) => d.id === id);
		if (liveDev) return shortName(liveDev.name);
		const pcDev = app.status?.openrgb?.devices.find((d) => d.id === id);
		if (pcDev) return shortName(pcDev.name);
		return disconnectedDeviceLabel(id);
	};
	const coverage = (m: Mask) => coverageOf(m, deviceName);
	/** The Covers choice: older single-device key masks show as Lights. */
	type Covers = 'all' | 'devices' | 'lights';
	const picking = (m: Mask | undefined) => m?.kind === 'keys' || m?.kind === 'lights';
	const coversOf = (m: Mask): Covers => (picking(m) ? 'lights' : (m.kind as Covers));
	function setMaskKind(k: Covers) {
		if (!layer || coversOf(layer.mask) === k) return;
		recordConfigChange();
		let stash = rememberedMasks.get(layer);
		if (!stash) {
			stash = {};
			rememberedMasks.set(layer, stash);
		}
		if (layer.mask.kind === 'devices') {
			stash.devices = [...layer.mask.ids];
		} else if (picking(layer.mask)) {
			stash.lights = lightsOf(layer.mask).map(([d, s]): Light => [d, s]);
		}
		if (k === 'all') {
			layer.mask = { kind: 'all' };
		} else if (k === 'devices') {
			const kb = preview.state.desk.find((d) => d.kind === 'keyboard') ?? preview.state.desk[0];
			const ids = stash.devices ? [...stash.devices] : kb ? [kb.id] : [];
			layer.mask = { kind: 'devices', ids };
		} else {
			const lights = stash.lights ? stash.lights.map(([d, s]): Light => [d, s]) : [];
			layer.mask = { kind: 'lights', lights };
		}
	}
	function toggleDevice(id: string) {
		if (layer?.mask.kind !== 'devices') return;
		recordConfigChange();
		const ids = layer.mask.ids;
		layer.mask.ids = ids.includes(id) ? ids.filter((x) => x !== id) : [...ids, id];
	}

	// ---- selection toolkit -------------------------------------------------------------------------
	let selectionTool = $state<'brush' | 'marquee'>('brush');
	let brushMode = $state<'add' | 'remove'>('add');
	let dragCheckpointed = false;

	const lightId = ([d, s]: Light) => `${d}\0${s}`;
	function sameLights(a: Light[], b: Light[]): boolean {
		if (a.length !== b.length) return false;
		const setA = new Set(a.map(lightId));
		if (setA.size !== b.length) return false;
		return b.every((l) => setA.has(lightId(l)));
	}

	function pick(h: Hit, phase: 'start' | 'move') {
		if (!layer || !picking(layer.mask)) return;
		const add = brushMode === 'add';
		if (phase === 'start') dragCheckpointed = false;
		if (hasLight(layer.mask, [h.device, h.shape]) === add) return;
		if (!dragCheckpointed) {
			recordConfigChange('studio:paint');
			dragCheckpointed = true;
		}
		layer.mask = paint(layer.mask, [h.device, h.shape], add);
	}
	function handleMarquee(lights: Light[], mode: 'replace' | 'add' | 'subtract') {
		if (!layer || !picking(layer.mask)) return;
		const current = lightsOf(layer.mask);
		let next: Mask;
		if (mode === 'replace') {
			const deduped = paintMany({ kind: 'lights', lights: [] }, lights, true);
			if (sameLights(current, lightsOf(deduped))) return;
			next = deduped;
		} else {
			next = paintMany(layer.mask, lights, mode === 'add');
			if (sameLights(current, lightsOf(next))) return;
		}
		recordConfigChange();
		layer.mask = next;
	}
	function togglePreset(lights: Light[]) {
		if (!layer || !picking(layer.mask) || lights.length === 0) return;
		const allSelected = lights.every((lt) => hasLight(layer.mask, lt));
		recordConfigChange();
		layer.mask = paintMany(layer.mask, lights, !allSelected);
	}
	function invertSelection() {
		if (!layer || !picking(layer.mask)) return;
		recordConfigChange();
		layer.mask = invertLights(layer.mask, preview.state.desk);
	}
	function toggleSingleLight(light: Light) {
		if (!layer || !picking(layer.mask)) return;
		recordConfigChange();
		layer.mask = paint(layer.mask, light, !hasLight(layer.mask, light));
	}
	const marked = $derived(layer && picking(layer.mask) ? markedOf(layer.mask) : undefined);
	const pickableDevices = $derived(preview.state.desk.filter((d) => !d.id.startsWith(PC)));
	const availablePresets = $derived(
		KEY_GROUP_PRESETS.map((p) => ({ ...p, lights: lightsForPreset(preview.state.desk, p.id) })).filter((p) => p.lights.length > 0)
	);
	/** Add every light of one device to the picked lights. */
	function selectDevice(id: string) {
		if (!layer || !picking(layer.mask)) return;
		const have = lightsOf(layer.mask);
		const target = allLightsOf(preview.state.desk, [id]);
		const next = paintMany(layer.mask, target, true);
		if (sameLights(have, lightsOf(next))) return;
		recordConfigChange();
		layer.mask = next;
	}
	function clearLights() {
		if (!layer || !picking(layer.mask) || !lightsOf(layer.mask).length) return;
		recordConfigChange();
		layer.mask = { kind: 'lights', lights: [] };
	}

	const effectPropGroup = (prop: string) =>
		prop === 'palette' || prop === 'color' ? 'color' : prop === 'background' || prop === 'background_color' ? 'background' : prop;

	const editableLayerEffect = createEditableEffect(
		() => layer?.effect ?? null,
		() => layer?.effect ?? null,
		(prop) => {
			if (!activeLayerKey) return;
			recordConfigChange(`studio:effect:${activeLayerKey}:${effectPropGroup(prop)}`);
		}
	);

	function setEffectKind(kind: LayerKind) {
		if (!layer || layer.effect.kind === kind) return;
		recordConfigChange();
		let stash = rememberedEffects.get(layer);
		if (!stash) {
			stash = new Map();
			rememberedEffects.set(layer, stash);
		}
		stash.set(layer.effect.kind, structuredClone($state.snapshot(layer.effect)) as LayerEffect);
		const wasDefaultName = layer.name === effectInfo(layer.effect.kind)?.label;
		const saved = stash.get(kind);
		layer.effect = saved ? structuredClone(saved) : effectInfo(kind)!.make();
		if (wasDefaultName) layer.name = effectInfo(kind)!.label;
	}
	function handleMove(ids: string[], dx: number, dy: number) {
		if (!dx && !dy) return;
		recordConfigChange(`desk-move:${ids.join(',')}`);
		moveOnDesk(config, preview.state.desk, ids, dx, dy);
	}
	function handleResetArrangement() {
		if (!Object.keys(config.desk ?? {}).length) return;
		recordConfigChange();
		resetDesk(config);
	}
	const displayOrder = $derived(studio ? studio.layers.map((l, i) => ({ l, i, key: layerKey(l) })).reverse() : []);
	const defaultWheelCenter = $derived.by((): [number, number] => {
		const kb = preview.state.desk.find((d) => d.kind === 'keyboard');
		return kb ? [kb.x + kb.w / 2, kb.y + kb.h / 2] : [8.1, 3.1];
	});
	const wheelActive = $derived(layer?.effect.kind === 'wheel');
	const wheelCenter = $derived<[number, number] | null>(layer?.effect.kind === 'wheel' ? layer.effect.center : null);
	function handleWheelCenter(next: [number, number] | null) {
		if (!layer || layer.effect.kind !== 'wheel') return;
		const sameCenter =
			(next === null && wheelCenter === null) ||
			(next !== null && wheelCenter !== null && next[0] === wheelCenter[0] && next[1] === wheelCenter[1]);
		if (sameCenter) return;
		recordConfigChange('wheel-center');
		layer.effect.center = next ? [next[0], next[1]] : null;
	}
</script>

<Workspace title={pageTitle('studio')} scope="computer" subtitle="Stack effects in layers. Each layer can cover the whole desk, some devices, or lights you pick." panelLabel="Layer settings">
	{#snippet tools()}
		{#if picking(layer?.mask)}
			<span class="hint">
				{#if selectionTool === 'marquee'}Drag a box on the desk to select lights{:else}Click or drag on the desk to {brushMode === 'add' ? 'add' : 'remove'} lights{/if}
			</span>
		{/if}
		<div class="history-tools" role="group" aria-label="Edit history">
			<button class="btn-quiet history-btn" type="button" disabled={!canUndo()} title={isMac ? 'Undo (⌘Z)' : 'Undo (Ctrl+Z)'} onclick={() => undoConfig()}>
				<Undo2 size={14} />Undo
			</button>
			<button class="btn-quiet history-btn" type="button" disabled={!canRedo()} title={isMac ? 'Redo (⇧⌘Z)' : 'Redo (Ctrl+Shift+Z)'} onclick={() => redoConfig()}>
				<Redo2 size={14} />Redo
			</button>
		</div>
	{/snippet}

	<div class="stage-desk">
		<DeskPreview
			desk={preview.state.desk}
			colors={preview.state.colors}
			{away}
			{marked}
			paused={preview.state.paused}
			onpause={preview.togglePause}
			selectionTool={picking(layer?.mask) ? selectionTool : 'brush'}
			wheelPassive={picking(layer?.mask)}
			onpick={picking(layer?.mask) && selectionTool === 'brush'
				? pick
				: !picking(layer?.mask) && preview.needs('keys')
					? (h, phase) => phase === 'start' && preview.press(h.x, h.y)
					: undefined}
			onmarquee={picking(layer?.mask) && selectionTool === 'marquee' ? handleMarquee : undefined}
			pickLabel={picking(layer?.mask)
				? selectionTool === 'marquee'
					? 'Your desk. Drag a rectangle to select lights; Shift adds and Alt removes.'
					: `Your desk. Click or drag to ${brushMode === 'add' ? 'add' : 'remove'} lights for this layer.`
				: 'Your desk. Click a key to preview a key press.'}
			onmove={handleMove}
			onreset={handleResetArrangement}
			wheelCenter={wheelActive ? wheelCenter : undefined}
			onwheelcenter={wheelActive ? handleWheelCenter : undefined}
		/>
	</div>

	{#if !studio}
		<div class="empty" in:fade={{ duration: ms(160) }}>
			<h2 class="section-title">Make your own lighting</h2>
			<p>Studio stacks effects on top of each other. Start with your current effect as the bottom layer, then add layers on top: a static colour on WASD, a ripple over the wave, the mat in one colour.</p>
			<div class="row">
				<button type="button" class="btn" onclick={() => begin(true)}>Start from the current effect</button>
				<button type="button" class="btn-quiet" onclick={() => begin(false)}>Start blank</button>
			</div>
		</div>
	{:else}
		<section class="layers" aria-labelledby="layers-title">
			<div class="layers-head">
				<h2 id="layers-title" class="section-title">Layers <span class="count">top to bottom</span></h2>
				<div class="row">
					<button type="button" class="btn-quiet" disabled={studio.layers.length >= MAX_STUDIO_LAYERS} onclick={() => addLayer('static', true)}><Paintbrush size={14} />Paint lights</button>
					<button type="button" class="btn-quiet" disabled={studio.layers.length >= MAX_STUDIO_LAYERS} aria-expanded={adding} onclick={() => (adding = !adding)}><Plus size={14} />Add layer</button>
				</div>
			</div>
			{#if adding}
				<div class="add" in:fade={{ duration: ms(140) }}>
					{#each EFFECTS as e (e.kind)}
						<button type="button" class="add-card" onclick={() => addLayer(e.kind)}>
							<span class="mini" style:background={swatchFor(e.make())}></span>{e.label}
						</button>
					{/each}
				</div>
			{/if}
			{#if soloLayer}
				<div class="solo-bar" role="status" in:fade={{ duration: ms(140) }}>
					<span>Previewing <b>{soloLayer.name}</b> solo · <button type="button" class="inline-link" onclick={() => (soloKey = null)}>Exit solo</button></span>
				</div>
			{/if}
			<ul>
				{#each displayOrder as { l, i, key }, displayIdx (key)}
					<li
						bind:this={rowEls[displayIdx]}
						class:sel={key === activeLayerKey}
						class:off={!l.enabled && key !== soloKey}
						class:dragging={dragState?.key === key}
						class:drop-before={dragState !== null &&
							dragState.targetSlot === displayIdx &&
							dragState.targetSlot !== dragState.fromDisplay &&
							dragState.targetSlot !== dragState.fromDisplay + 1}
						class:drop-after={dragState !== null &&
							displayIdx === displayOrder.length - 1 &&
							dragState.targetSlot === displayOrder.length &&
							dragState.fromDisplay !== displayOrder.length - 1}
					>
						<span
							class="drag-handle"
							class:disabled={studio.layers.length <= 1 || editingKey === key}
							role="presentation"
							title={studio.layers.length <= 1 ? 'Add another layer to reorder' : 'Drag to reorder'}
							onpointerdown={(e) => startLayerDrag(e, displayIdx, key)}
							onpointermove={moveLayerDrag}
							onpointerup={endLayerDrag}
							onpointercancel={cancelLayerDrag}
						><GripVertical size={14} /></span>
						{#if editingKey === key}
							<div class="pick editing">
								<span class="mini" style:background={swatchFor(l.effect)}></span>
								<input
									bind:this={renameInputEl}
									class="input rename-input"
									aria-label="Rename layer"
									bind:value={editingName}
									onkeydown={(e) => {
										if (e.key === 'Enter') {
											e.preventDefault();
											commitRename(l, key);
										} else if (e.key === 'Escape') {
											e.preventDefault();
											e.stopPropagation();
											cancelRename();
										}
									}}
									onblur={() => commitRename(l, key)}
								/>
								<span class="lcov">{coverage(l.mask)}{l.opacity < 1 ? ` · ${Math.round(l.opacity * 100)}%` : ''}</span>
							</div>
						{:else}
							<button
								type="button"
								class="pick"
								aria-pressed={key === activeLayerKey}
								onclick={() => {
									selectedKey = key;
									lastSelectedIndex = i;
								}}
								ondblclick={() => startRename(l, key)}
							>
								<span class="mini" style:background={swatchFor(l.effect)}></span>
								<span class="lname">{l.name}</span>
								<span class="lcov">{coverage(l.mask)}{l.opacity < 1 ? ` · ${Math.round(l.opacity * 100)}%` : ''}</span>
							</button>
						{/if}
						<button
							type="button"
							class="solo-btn"
							aria-pressed={key === soloKey}
							aria-label={key === soloKey ? `Exit solo for ${l.name}` : `Solo ${l.name} in preview`}
							title={key === soloKey ? 'Exit solo preview' : 'Solo in preview'}
							onclick={() => (soloKey = soloKey === key ? null : key)}
						>Solo</button>
						<button type="button" class="ib" aria-label="Rename {l.name}" title="Rename layer" onclick={() => startRename(l, key)}><Pencil size={14} /></button>
						<button type="button" class="ib" aria-label="Duplicate {l.name}" title="Duplicate layer" disabled={studio.layers.length >= MAX_STUDIO_LAYERS} onclick={() => duplicate(i)}><Copy size={14} /></button>
						<button
							type="button"
							class="ib"
							aria-label={l.enabled ? `Hide ${l.name}` : `Show ${l.name}`}
							title={l.enabled ? 'Hide layer' : 'Show layer'}
							onclick={() => {
								recordConfigChange();
								l.enabled = !l.enabled;
							}}
						>
							{#if l.enabled}<Eye size={15} />{:else}<EyeOff size={15} />{/if}
						</button>
						<button type="button" class="ib" aria-label="Move {l.name} up" title="Move up" disabled={i === studio.layers.length - 1} onclick={() => move(i, 1)}><ArrowUp size={15} /></button>
						<button type="button" class="ib" aria-label="Move {l.name} down" title="Move down" disabled={i === 0} onclick={() => move(i, -1)}><ArrowDown size={15} /></button>
						<button type="button" class="ib" aria-label="Delete {l.name}" title="Delete layer" disabled={studio.layers.length <= 1} onclick={() => remove(i)}><Trash2 size={15} /></button>
					</li>
				{/each}
			</ul>
		</section>
	{/if}

	{#snippet panel()}
		{#if layer && activeLayerKey}
			{#key activeLayerKey}
				<div class="settings" in:fade={{ duration: ms(140) }}>
					<label class="field">
						<span class="label">Layer name</span>
						<input
							class="input"
							value={layer.name}
							oninput={(e) => {
								const next = e.currentTarget.value;
								if (next === layer.name) return;
								recordConfigChange(`studio:name:${activeLayerKey}`);
								layer.name = next;
							}}
						/>
					</label>

					<div class="field">
						<span class="label">Covers</span>
						<Segmented
							label="Covers"
							options={[
								{ value: 'all' as const, label: 'Desk' },
								{ value: 'devices' as const, label: 'Devices' },
								{ value: 'lights' as const, label: 'Lights' }
							]}
							value={coversOf(layer.mask)}
							onchange={setMaskKind}
						/>
						{#if layer.mask.kind === 'devices'}
							{@const ids = layer.mask.ids}
							{@const disconnectedIds = ids.filter((id) => !preview.state.desk.some((d) => d.id === id))}
							{#if preview.state.desk.length === 0 && disconnectedIds.length === 0}
								<p class="note">No devices detected yet.</p>
							{:else}
								<div class="devs">
									{#each preview.state.desk as d (d.id)}
										<label class="dev"><input type="checkbox" checked={ids.includes(d.id)} onchange={() => toggleDevice(d.id)} />{deviceName(d.id)}</label>
									{/each}
									{#each disconnectedIds as id (id)}
										<label class="dev disconnected"><input type="checkbox" checked onchange={() => toggleDevice(id)} />{deviceName(id)}</label>
									{/each}
								</div>
							{/if}
						{:else if picking(layer.mask)}
							{#if preview.state.desk.length === 0}
								<p class="note">No devices detected yet.</p>
							{:else}
								<div class="toolkit">
									<Segmented
										label="Selection tool"
										options={[
											{ value: 'brush' as const, label: 'Brush' },
											{ value: 'marquee' as const, label: 'Marquee' }
										]}
										value={selectionTool}
										onchange={(t) => (selectionTool = t)}
									/>
									{#if selectionTool === 'brush'}
										<Segmented
											label="Brush mode"
											options={[
												{ value: 'add' as const, label: 'Add' },
												{ value: 'remove' as const, label: 'Remove' }
											]}
											value={brushMode}
											onchange={(m) => (brushMode = m)}
										/>
										<p class="note">{coverage(layer.mask)}. Click or drag on the desk to {brushMode === 'add' ? 'add' : 'remove'} lights.</p>
									{:else}
										<p class="note">{coverage(layer.mask)}. Drag a rectangle on the desk to select lights. Shift adds, Alt removes.</p>
									{/if}
									{#if availablePresets.length > 0}
										<div class="chips" role="group" aria-label="Key group presets">
											{#each availablePresets as preset (preset.id)}
												{@const allSelected = preset.lights.every((lt) => hasLight(layer.mask, lt))}
												<button
													type="button"
													class="sel-chip"
													aria-pressed={allSelected}
													onclick={() => togglePreset(preset.lights)}
												>{preset.label}</button>
											{/each}
										</div>
									{/if}
									<div class="chips" role="group" aria-label="Selection actions">
										{#each pickableDevices as d (d.id)}
											<button type="button" class="sel-chip" onclick={() => selectDevice(d.id)}>All of {deviceName(d.id)}</button>
										{/each}
										<button type="button" class="sel-chip" disabled={pickableDevices.length === 0} onclick={invertSelection}>Invert</button>
										<button type="button" class="sel-chip" disabled={!lightsOf(layer.mask).length} onclick={clearLights}>Clear</button>
									</div>
									{#if pickableDevices.length > 0}
										<details class="light-list">
											<summary>Pick lights from a list ({lightsOf(layer.mask).length} selected)</summary>
											<div class="light-groups">
												{#each pickableDevices as d (d.id)}
													<div class="light-group">
														<p class="group-name">{deviceName(d.id)}</p>
														<div class="light-checks">
															{#each d.shapes as s (s.name)}
																<label class="light-check">
																	<input
																		type="checkbox"
																		checked={hasLight(layer.mask, [d.id, s.name])}
																		onchange={() => toggleSingleLight([d.id, s.name])}
																	/>
																	<span>{s.name}</span>
																</label>
															{/each}
														</div>
													</div>
												{/each}
											</div>
										</details>
									{/if}
								</div>
							{/if}
						{/if}
					</div>

					<Slider
						label="Opacity"
						min={0}
						max={100}
						bind:value={() => Math.round(layer.opacity * 100), (v) => {
							const next = v / 100;
							if (next === layer.opacity) return;
							recordConfigChange(`studio:opacity:${activeLayerKey}`);
							layer.opacity = next;
						}}
						format={(v) => `${Math.round(v)}%`}
					/>

					<div class="divider"></div>
					<label class="field">
						<span class="label">Effect</span>
						<select class="input" value={layer.effect.kind} onchange={(e) => setEffectKind(e.currentTarget.value as LayerKind)}>
							{#each EFFECTS as e (e.kind)}<option value={e.kind}>{e.label}</option>{/each}
						</select>
					</label>
					<EffectSettings effect={editableLayerEffect} {defaultWheelCenter} />
					{#if preview.needs('keys') || preview.needs('audio')}
						<div class="divider"></div>
						{#if preview.needs('keys')}
							<Toggle label="Simulate typing in the preview" bind:checked={preview.state.simulateTyping} />
						{/if}
						{#if preview.needs('audio')}
							<p class="note">The preview uses a simulated audio level. Your computer's real audio drives the desk once saved.</p>
						{/if}
					{/if}
				</div>
			{/key}
		{:else}
			<p class="note">Start a composition to edit layers.</p>
		{/if}
	{/snippet}
</Workspace>

<style>
	.stage-desk {
		width: 100%;
		aspect-ratio: 2.56;
		max-height: 40vh;
	}
	.hint {
		color: var(--color-ink-3);
		font-size: 12px;
	}
	.history-tools {
		display: inline-flex;
		align-items: center;
		gap: 4px;
	}
	.history-btn {
		padding: 0 10px;
		font-size: 12px;
	}
	.empty {
		display: grid;
		gap: 10px;
		justify-items: start;
		max-width: 620px;
	}
	.empty p {
		margin: 0;
		color: var(--color-ink-2);
		line-height: 1.55;
	}
	.row {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
	.layers {
		display: grid;
		gap: 10px;
	}
	.layers-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
	}
	.count {
		margin-left: 6px;
		color: var(--color-ink-3);
		font-family: var(--font-sans);
		font-size: 12px;
		font-weight: 400;
	}
	.add {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(140px, 1fr));
		gap: 6px;
		padding: 8px;
		border: var(--hair);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
	}
	.add-card {
		display: flex;
		align-items: center;
		gap: 8px;
		height: 34px;
		padding: 0 8px 0 4px;
		border: 0;
		border-radius: var(--radius);
		background: none;
		font-weight: 500;
		text-align: left;
	}
	.add-card:hover {
		background: var(--color-surface-2);
	}
	.mini {
		width: 34px;
		height: 24px;
		border-radius: 4px;
		box-shadow: inset 0 0 0 1px rgb(0 0 0 / 0.1);
		flex: none;
	}
	.solo-bar {
		display: flex;
		align-items: center;
		padding: 8px 12px;
		border: var(--hair-strong);
		border-radius: var(--radius);
		background: var(--color-surface);
		color: var(--color-ink-2);
		font-size: 12.5px;
	}
	.solo-bar b {
		color: var(--color-ink);
		font-weight: 600;
	}
	.inline-link {
		border: 0;
		padding: 0;
		background: none;
		color: var(--color-ink);
		font-weight: 600;
		text-decoration: underline;
		text-underline-offset: 2px;
	}
	.inline-link:hover {
		opacity: 0.78;
	}
	ul {
		display: grid;
		gap: 4px;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	li {
		position: relative;
		display: flex;
		align-items: center;
		gap: 2px;
		padding: 0 6px 0 2px;
		border: 1px solid var(--color-seam);
		border-radius: var(--radius);
		background: var(--color-surface);
		transition: opacity var(--t-mid) var(--ease);
	}
	li.sel {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	li.off .pick {
		opacity: 0.5;
	}
	li.dragging {
		opacity: 0.5;
	}
	li.drop-before::before,
	li.drop-after::after {
		content: '';
		position: absolute;
		left: 0;
		right: 0;
		height: 2px;
		border-radius: 1px;
		background: var(--color-select);
		pointer-events: none;
	}
	li.drop-before::before {
		top: -3px;
	}
	li.drop-after::after {
		bottom: -3px;
	}
	.drag-handle {
		display: grid;
		place-items: center;
		width: 22px;
		height: 36px;
		flex: none;
		color: var(--color-ink-4);
		cursor: grab;
		touch-action: none;
	}
	.drag-handle:hover:not(.disabled) {
		color: var(--color-ink-2);
	}
	.drag-handle:active:not(.disabled) {
		cursor: grabbing;
	}
	.drag-handle.disabled {
		opacity: 0.3;
		cursor: default;
	}
	.pick {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr) auto;
		align-items: center;
		gap: 10px;
		flex: 1;
		min-width: 0;
		height: 44px;
		padding: 0 10px 0 4px;
		border: 0;
		background: none;
		text-align: left;
	}
	.pick.editing {
		padding-right: 6px;
	}
	.rename-input {
		height: 30px;
		width: 100%;
		min-width: 0;
		padding: 0 8px;
		font-weight: 600;
	}
	.solo-btn {
		height: 26px;
		padding: 0 8px;
		margin-right: 2px;
		border: 1px solid var(--color-seam-2);
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--color-ink-2);
		font-size: 11.5px;
		font-weight: 600;
		white-space: nowrap;
	}
	.solo-btn:hover {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.solo-btn[aria-pressed='true'] {
		border-color: var(--color-ink);
		background: var(--color-ink);
		color: var(--color-ground);
	}
	.solo-btn:focus-visible,
	.sel-chip:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
	}
	.toolkit {
		display: grid;
		gap: 10px;
	}
	.chips {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}
	.sel-chip {
		height: 28px;
		padding: 0 10px;
		border: 1px solid var(--color-seam-2);
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--color-ink-2);
		font-size: 12px;
		font-weight: 500;
		white-space: nowrap;
		transition:
			background-color var(--t-fast) var(--ease),
			border-color var(--t-fast) var(--ease),
			color var(--t-fast) var(--ease);
	}
	.sel-chip:hover:not(:disabled) {
		background: var(--color-surface-2);
		border-color: var(--color-ink-4);
		color: var(--color-ink);
	}
	.sel-chip[aria-pressed='true'] {
		border-color: var(--color-ink);
		background: var(--color-ink);
		color: var(--color-ground);
	}
	.sel-chip:disabled {
		opacity: 0.38;
	}
	.light-list {
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-surface);
		padding: 6px 10px;
	}
	.light-list summary {
		cursor: pointer;
		font-size: 12px;
		font-weight: 500;
		color: var(--color-ink-2);
		padding: 2px 0;
	}
	.light-list summary:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
		border-radius: 3px;
	}
	.light-groups {
		display: grid;
		gap: 10px;
		max-height: 220px;
		overflow: auto;
		margin-top: 8px;
		padding-top: 8px;
		border-top: var(--hair);
	}
	.light-group {
		display: grid;
		gap: 6px;
	}
	.group-name {
		margin: 0;
		font-size: 11.5px;
		font-weight: 600;
		color: var(--color-ink-3);
	}
	.light-checks {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(92px, 1fr));
		gap: 4px 8px;
	}
	.light-check {
		display: flex;
		align-items: center;
		gap: 6px;
		font-size: 12px;
		color: var(--color-ink-2);
		min-width: 0;
	}
	.light-check span {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.light-check input {
		accent-color: var(--color-ink);
		margin: 0;
		flex: none;
	}
	.lname {
		font-weight: 600;
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.lcov {
		color: var(--color-ink-3);
		font-size: 12px;
		white-space: nowrap;
	}
	.ib {
		display: grid;
		place-items: center;
		width: 28px;
		height: 28px;
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		color: var(--color-ink-3);
	}
	.ib:hover:not(:disabled) {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.ib:disabled {
		opacity: 0.3;
	}
	.settings {
		display: grid;
		gap: 18px;
	}
	.field {
		display: grid;
		gap: 8px;
	}
	.devs {
		display: grid;
		gap: 4px;
	}
	.dev {
		display: flex;
		align-items: center;
		gap: 8px;
	}
	.dev.disconnected {
		color: var(--color-ink-3);
	}
	.dev input {
		accent-color: var(--color-ink);
		margin: 0;
	}
	.note {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.5;
	}
	.divider {
		height: 1px;
		background: var(--color-seam);
	}
	select.input {
		appearance: auto;
	}
</style>
