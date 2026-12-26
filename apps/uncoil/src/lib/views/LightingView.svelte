<script lang="ts">
	import { onMount } from 'svelte';
	import { fade } from 'svelte/transition';
	import {
		BookmarkPlus,
		ChevronRight,
		Copy,
		Download,
		Ellipsis,
		Layers,
		Paintbrush,
		Pencil,
		Pin,
		PinOff,
		Redo2,
		RefreshCw,
		RotateCcw,
		Trash2,
		Undo2,
		Upload,
		X
	} from '@lucide/svelte';
	import { ms } from '#lib/motion.ts';
	import Workspace from '#lib/components/Workspace.svelte';
	import { pageTitle } from '#lib/pages.ts';
	import DeskPreview, { type Hit } from '#lib/components/DeskPreview.svelte';
	import EffectSettings from '#lib/components/EffectSettings.svelte';
	import EffectSwatch from '#lib/components/EffectSwatch.svelte';
	import Segmented from '#lib/components/Segmented.svelte';
	import Slider from '#lib/components/Slider.svelte';
	import Toggle from '#lib/components/Toggle.svelte';
	import { EFFECTS, effectInfo, swatchFor, type LayerKind } from '#lib/effects.ts';
	import {
		MAX_IMPORT_BYTES,
		MAX_SCENES,
		MAX_SCENE_NAME_LEN,
		cloneEffect,
		exportScenesJson,
		makeSceneId,
		parseImportedScenes,
		sceneMatchesConfig,
		truncateCodePoints
	} from '#lib/scenes.ts';
	import {
		KEY_GROUP_PRESETS,
		coverage,
		hasLight,
		invertLights,
		lightsForPreset,
		lightsOf,
		markedOf,
		paint,
		paintMany,
		type KeyGroupPresetId,
		type Light
	} from '#lib/masks.ts';
	import { createPreview } from '#lib/preview.svelte.ts';
	import { daemon } from '#lib/api.ts';
	import { pipe, loadDevices, errorText, shortName } from '#lib/daemon.svelte.ts';
	import { joinWords } from '#lib/checks.ts';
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
	import { moveOnDesk, resetDesk } from '#lib/desk.ts';
	import {
		baseOf,
		canEnsureZone,
		createEditableEffect,
		disconnectedDeviceLabel,
		dropZone,
		editFor,
		effectOn,
		effectsEqual,
		ensureZoneForEdit,
		formatDeviceId,
		hasCustomZone,
		hasOwnZone,
		sharedEffectFor,
		zonable,
		zoneFor,
		type Target
	} from '#lib/zones.svelte.ts';
	import type { Config, EffectState, LayerEffect, LightingScene, Mask } from '#lib/types.ts';

	let { config, onstudio }: { config: Config; onstudio: () => void } = $props();
	const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);

	const previewConfig = $derived.by((): Config => ({
		effect: config.effect,
		brightness: config.brightness,
		saturation: config.saturation,
		fps: config.fps,
		display: config.display,
		desk: config.desk,
		openrgb_hardware_rainbow: config.openrgb_hardware_rainbow,
		openrgb: config.openrgb
	}));
	const preview = createPreview(() => previewConfig);
	onMount(() => {
		loadDevices();
		const stopPreview = preview.start();
		const stopShortcuts = installConfigUndoShortcuts();
		const stopUnload = installFlushOnUnload();
		return () => {
			stopPreview();
			stopShortcuts();
			stopUnload();
		};
	});

	// ---- what is being lit: the whole desk, some devices, or picked lights ------------------------------
	let target = $state<Target>({ kind: 'desk' });
	let hoveredEffect = $state<LayerKind | null>(null);
	let replacedStudio = $state(false);
	const zoned = $derived(zonable(config));
	const PC = 'openrgb:';
	/** One chip per device, OpenRGB's PC devices together as one. */
	const chips = $derived.by(() => {
		const out: { key: string; label: string; ids: string[] }[] = [];
		const pcIds: string[] = [];
		for (const d of preview.state.desk) {
			if (d.id.startsWith(PC)) pcIds.push(d.id);
			else out.push({ key: d.id, label: shortName(d.name), ids: [d.id] });
		}
		if (pcIds.length) out.push({ key: PC, label: 'PC', ids: pcIds });
		return out;
	});
	const name = (id: string) => {
		if (id.startsWith(PC)) return 'PC';
		const d = preview.state.desk.find((x) => x.id === id);
		return d ? shortName(d.name) : disconnectedDeviceLabel(id);
	};
	const chosenIds = $derived(target.kind === 'devices' ? new Set(target.ids) : new Set<string>());
	const chipOn = (ids: string[]) => ids.every((id) => chosenIds.has(id));

	// Selection is purely ephemeral: never create, mutate, or tidy zones until an actual edit happens.
	function choose(t: Target) {
		target = t;
	}
	/** A device chip or a click on the desk: choose it alone, or add / remove it with Ctrl or Shift. */
	function toggle(ids: string[], add: boolean) {
		const cur = target.kind === 'devices' ? target.ids : [];
		const on = ids.every((id) => cur.includes(id));
		let next: string[];
		if (add) next = on ? cur.filter((id) => !ids.includes(id)) : [...cur, ...ids.filter((id) => !cur.includes(id))];
		else next = on && cur.length === ids.length ? [] : [...ids];
		choose(next.length ? { kind: 'devices', ids: next } : { kind: 'desk' });
	}
	function clickDevice(id: string, add: boolean) {
		const chip = chips.find((c) => c.ids.includes(id));
		if (chip) toggle(chip.ids, add);
	}

	$effect(() => {
		if (!zoned) {
			if (replacedStudio) replacedStudio = false;
			if (target.kind !== 'desk') target = { kind: 'desk' };
		}
	});

	$effect(() => {
		if (target.kind === 'devices') {
			const live = new Set(preview.state.desk.map((d) => d.id));
			const kept = target.ids.filter((id) => live.has(id));
			if (kept.length === 0) target = { kind: 'desk' };
			else if (kept.length !== target.ids.length) target = { kind: 'devices', ids: kept };
		} else if (target.kind === 'lights' && preview.state.desk.length === 0) {
			target = { kind: 'desk' };
		}
	});

	const hasAny = (l: { mask: Mask }) => lightsOf(l.mask).length > 0;

	// ---- the effect being edited -------------------------------------------------------------------
	const zone = $derived(zoned ? zoneFor(config, target) : undefined);
	const shared = $derived(zoned ? sharedEffectFor(config, target) : null);
	const current = $derived<LayerEffect | null>(shared && !shared.mixed ? shared.effect : null);
	const targetKey = $derived(target.kind === 'devices' ? `devices:${[...target.ids].toSorted().join(',')}` : target.kind);
	const customZone = $derived(zoned && hasCustomZone(config, target));
	const targetBlocked = $derived(zoned && target.kind !== 'desk' && !canEnsureZone(config, target));
	const lightsBlocked = $derived(zoned && !canEnsureZone(config, { kind: 'lights' }));
	let zoneLimitNote = $state<string | null>(null);
	$effect(() => {
		void targetKey;
		zoneLimitNote = null;
	});
	function canEditTarget(t: Target = target): boolean {
		if (t.kind === 'desk' || canEnsureZone(config, t)) {
			zoneLimitNote = null;
			return true;
		}
		zoneLimitNote = 'Maximum of 64 layers reached. Open Studio to remove or combine layers first.';
		return false;
	}

	const effectPropGroup = (prop: string) =>
		prop === 'palette' || prop === 'color' ? 'color' : prop === 'background' || prop === 'background_color' ? 'background' : prop;

	const editableEffect = createEditableEffect(
		() => (shared && !shared.mixed ? shared.effect : null),
		() => {
			if (target.kind === 'desk') return baseOf(config);
			return ensureZoneForEdit(config, target, name)?.effect ?? null;
		},
		(prop) => {
			replacedStudio = false;
			recordConfigChange(`lighting:${targetKey}:${effectPropGroup(prop)}`);
		},
		() => canEditTarget()
	);

	// Breakdown for the mixed-effects panel: readable without colour via label + effect name.
	const mixedItems = $derived.by(() => {
		if (!shared?.mixed || target.kind !== 'devices') return [];
		const out: { key: string; label: string; effect: LayerEffect; effectLabel: string }[] = [];
		const seenPc = new Set<string>();
		for (const id of target.ids) {
			if (id.startsWith(PC)) {
				const pcKey = PC;
				if (seenPc.has(pcKey)) continue;
				seenPc.add(pcKey);
				const pcIds = target.ids.filter((x) => x.startsWith(PC));
				const eff = effectOn(config, pcIds[0]);
				const pcMixed = pcIds.some((x) => !effectsEqual(effectOn(config, x), eff));
				out.push({ key: pcKey, label: 'PC', effect: eff, effectLabel: pcMixed ? 'Mixed effects' : (effectInfo(eff.kind)?.label ?? eff.kind) });
				continue;
			}
			const eff = effectOn(config, id);
			out.push({ key: id, label: name(id), effect: eff, effectLabel: effectInfo(eff.kind)?.label ?? eff.kind });
		}
		return out;
	});

	// Remember each effect's settings while you flip between them.
	const remembered = new Map<LayerKind, LayerEffect>();
	function setKind(kind: LayerKind) {
		if (!zoned) {
			// A Studio composition: picking an effect replaces it, with an inline Undo banner.
			recordConfigChange();
			config.effect = structuredClone(remembered.get(kind) ?? effectInfo(kind)!.make());
			target = { kind: 'desk' };
			replacedStudio = true;
			return;
		}
		if (shared && !shared.mixed && shared.effect.kind === kind) return;
		if (!canEditTarget()) return;
		replacedStudio = false;
		recordConfigChange();
		if (shared && !shared.mixed) {
			remembered.set(shared.effect.kind, structuredClone($state.snapshot(shared.effect)) as LayerEffect);
		}
		editFor(config, target, name).set(structuredClone(remembered.get(kind) ?? effectInfo(kind)!.make()));
	}

	// Picking lights: Brush (explicit Add / Remove) or Marquee rectangle selection, plus quick presets.
	let selectionTool = $state<'brush' | 'marquee'>('brush');
	let brushMode = $state<'add' | 'remove'>('add');
	let dragCheckpointed = false;
	const pickableDevices = $derived(preview.state.desk.filter((d) => !d.id.startsWith(PC)));
	const availablePresets = $derived(KEY_GROUP_PRESETS.filter((p) => lightsForPreset(preview.state.desk, p.id).length > 0));
	const presetActive = (presetId: KeyGroupPresetId) => {
		if (!zone) return false;
		const lights = lightsForPreset(preview.state.desk, presetId);
		return lights.length > 0 && lights.every((l) => hasLight(zone.mask, l));
	};
	const sameLights = (a: Light[], b: Light[]) => {
		if (a.length !== b.length) return false;
		const set = new Set(a.map(([d, s]) => `${d}\0${s}`));
		return b.every(([d, s]) => set.has(`${d}\0${s}`));
	};
	function pick(h: Hit, phase: 'start' | 'move') {
		const add = brushMode === 'add';
		const light: Light = [h.device, h.shape];
		const existing = zoneFor(config, { kind: 'lights' });
		const curLights = existing ? lightsOf(existing.mask) : [];
		if (hasLight({ kind: 'lights', lights: curLights }, light) === add) return;
		if (!canEditTarget({ kind: 'lights' })) return;
		if (phase === 'start' || !dragCheckpointed) {
			replacedStudio = false;
			recordConfigChange('lighting:pick-lights');
			dragCheckpointed = true;
		}
		const z = ensureZoneForEdit(config, { kind: 'lights' }, name);
		if (!z) return;
		z.mask = paint(z.mask, light, add);
	}
	function toggleSingleLight(light: Light, input?: HTMLInputElement) {
		const existing = zoneFor(config, { kind: 'lights' });
		const curLights = existing ? lightsOf(existing.mask) : [];
		const currentlyOn = hasLight({ kind: 'lights', lights: curLights }, light);
		const add = !currentlyOn;
		if (!canEditTarget({ kind: 'lights' })) {
			if (input) input.checked = currentlyOn;
			return;
		}
		replacedStudio = false;
		recordConfigChange();
		const z = ensureZoneForEdit(config, { kind: 'lights' }, name);
		if (!z) {
			if (input) input.checked = currentlyOn;
			return;
		}
		z.mask = paint(z.mask, light, add);
	}
	function handleMarquee(lights: Light[], mode: 'replace' | 'add' | 'subtract') {
		const existing = zoneFor(config, { kind: 'lights' });
		const curMask: Mask = existing ? existing.mask : { kind: 'lights', lights: [] };
		const curLights = lightsOf(curMask);
		if (mode === 'replace') {
			if (!lights.length && !curLights.length) return;
			if (sameLights(curLights, lights)) return;
			if (!canEditTarget({ kind: 'lights' })) return;
			replacedStudio = false;
			recordConfigChange();
			const z = ensureZoneForEdit(config, { kind: 'lights' }, name);
			if (!z) return;
			z.mask = { kind: 'lights', lights: [...lights] };
			return;
		}
		if (!lights.length) return;
		const nextMask = paintMany(curMask, lights, mode === 'add');
		if (sameLights(curLights, lightsOf(nextMask))) return;
		if (!canEditTarget({ kind: 'lights' })) return;
		replacedStudio = false;
		recordConfigChange();
		const z = ensureZoneForEdit(config, { kind: 'lights' }, name);
		if (!z) return;
		z.mask = nextMask;
	}
	function applyPreset(presetId: KeyGroupPresetId) {
		const lights = lightsForPreset(preview.state.desk, presetId);
		if (!lights.length) return;
		if (!canEditTarget({ kind: 'lights' })) return;
		replacedStudio = false;
		recordConfigChange();
		const z = ensureZoneForEdit(config, { kind: 'lights' }, name);
		if (!z) return;
		const allOn = lights.every((l) => hasLight(z.mask, l));
		z.mask = paintMany(z.mask, lights, !allOn);
	}
	function handleInvertLights() {
		const existing = zoneFor(config, { kind: 'lights' });
		const curMask: Mask = existing ? existing.mask : { kind: 'lights', lights: [] };
		const next = invertLights(curMask, preview.state.desk);
		if (sameLights(lightsOf(curMask), lightsOf(next))) return;
		if (!canEditTarget({ kind: 'lights' })) return;
		replacedStudio = false;
		recordConfigChange();
		const z = ensureZoneForEdit(config, { kind: 'lights' }, name);
		if (!z) return;
		z.mask = next;
	}
	function handleClearLights() {
		const z = zoneFor(config, { kind: 'lights' });
		if (!z || !lightsOf(z.mask).length) return;
		replacedStudio = false;
		recordConfigChange();
		z.mask = { kind: 'lights', lights: [] };
	}
	const marked = $derived(target.kind === 'lights' && zone ? markedOf(zone.mask) : undefined);

	const liveIds = $derived(new Set(app.status?.devices.map((d) => d.id) ?? []));
	const deskIds = $derived(new Set(preview.state.desk.map((d) => d.id)));
	const away = $derived(new Set(app.status ? preview.state.desk.filter((d) => !liveIds.has(d.id) && !d.id.startsWith(PC)).map((d) => d.id) : []));
	const HW_LABELS: Record<string, string> = {
		off: 'Off',
		static: 'Static',
		breathing: 'Breathing',
		spectrum: 'Spectrum',
		wave: 'Wave',
		wheel: 'Wheel',
		reactive: 'Reactive',
		starlight: 'Starlight'
	};
	const hwLabel = (spec: string) => {
		const k = spec.split(' ')[0];
		return HW_LABELS[k] ?? k;
	};
	const hwOverrides = $derived(pipe.devices.filter((d) => d.hw_effect && d.features.includes('lighting') && deskIds.has(d.id)));
	let rejoining = $state<Record<string, boolean>>({});
	let rejoinError = $state<string | null>(null);
	async function rejoinDesk(id: string) {
		rejoining = { ...rejoining, [id]: true };
		rejoinError = null;
		try {
			const r = await daemon<EffectState>('effect.software', id);
			pipe.devices = pipe.devices.map((d) => (d.id === id ? { ...d, hw_effect: r.effect } : d));
		} catch (e) {
			rejoinError = errorText(e);
		} finally {
			rejoining = { ...rejoining, [id]: false };
		}
	}
	const unlitDevices = $derived(
		pipe.devices.filter((d) => !d.features.includes('lighting') && !deskIds.has(d.id) && (!app.status || liveIds.has(d.id)))
	);

	// ---- effect card radiogroup roving tabindex & 2D arrow navigation ------------------------------
	let cardsEl = $state<HTMLDivElement | null>(null);
	let cardEls: (HTMLButtonElement | null)[] = $state([]);
	const activeEffectIndex = $derived(current ? EFFECTS.findIndex((e) => e.kind === current.kind) : -1);
	let focusedEffectIndex = $state(0);
	const effectTabStop = $derived(activeEffectIndex >= 0 ? activeEffectIndex : Math.min(focusedEffectIndex, EFFECTS.length - 1));

	function gridCols(): number {
		if (cardsEl) {
			const tpl = getComputedStyle(cardsEl).gridTemplateColumns.trim();
			if (tpl && tpl !== 'none') {
				const count = tpl.split(/\s+/).filter(Boolean).length;
				if (count > 0) return count;
			}
		}
		const first = cardEls[0];
		if (!first) return 1;
		const top = first.offsetTop;
		let count = 0;
		for (const el of cardEls) {
			if (el && el.offsetTop === top) count++;
			else if (el) break;
		}
		return Math.max(1, count);
	}

	function onEffectKeydown(ev: KeyboardEvent, i: number) {
		const n = EFFECTS.length;
		if (!n) return;
		let next = -1;
		if (ev.key === 'ArrowRight') next = (i + 1) % n;
		else if (ev.key === 'ArrowLeft') next = (i - 1 + n) % n;
		else if (ev.key === 'ArrowDown') {
			const cols = gridCols();
			next = i + cols < n ? i + cols : i % cols;
		} else if (ev.key === 'ArrowUp') {
			const cols = gridCols();
			next = i - cols;
			if (next < 0) {
				next = i;
				while (next + cols < n) next += cols;
			}
		} else if (ev.key === 'Home') next = 0;
		else if (ev.key === 'End') next = n - 1;
		else return;
		ev.preventDefault();
		focusedEffectIndex = next;
		cardEls[next]?.focus();
		if (zoned && !shared?.mixed) setKind(EFFECTS[next].kind);
	}

	// ---- saturation applicability ------------------------------------------------------------------
	function layerUsesSaturation(e: LayerEffect): boolean {
		switch (e.kind) {
			case 'wave':
			case 'spectrum':
			case 'wheel':
				return true;
			case 'breathing':
			case 'starlight':
				return e.colors.length === 0;
			case 'reactive':
			case 'ripple':
				return e.color === null;
			case 'audio_meter':
				return e.palette === 'rainbow';
			case 'static':
			case 'fire':
			case 'off':
				return false;
		}
	}
	const deskUsesSat = $derived(
		config.effect.kind === 'studio'
			? config.effect.layers.some((l) => l.enabled && l.opacity > 0 && layerUsesSaturation(l.effect))
			: layerUsesSaturation(config.effect)
	);
	const info = $derived(current ? effectInfo(current.kind) : null);
	const satHint = $derived.by(() => {
		if (!deskUsesSat) {
			if (!zoned) return 'Only affects rainbow effects; none of the active layers use a rainbow.';
			if (current?.kind === 'fire') return 'Only affects rainbow effects; Fire uses its own flame palette.';
			if (current) return `Only affects rainbow effects; ${info?.label ?? 'this effect'} uses its own colours.`;
			return 'Only affects rainbow effects; the current lighting uses fixed colours.';
		}
		if (current && !layerUsesSaturation(current)) {
			return `Applies to rainbow effects on the desk; ${info?.label ?? 'this effect'} uses its own colours.`;
		}
		return undefined;
	});
	const needsKeys = $derived(preview.needs('keys'));
	const where = $derived.by(() => {
		if (target.kind === 'desk') return 'On the whole desk';
		if (target.kind === 'lights') {
			return zone && hasAny(zone)
				? coverage(zone.mask, name).replace(/^./, (c) => c.toUpperCase())
				: 'No lights picked yet: click or drag on the desk';
		}
		const label = `On ${[...new Set(target.ids.map(name))].join(', ')}`;
		return !customZone && !shared?.mixed ? `${label} · Follows the desk` : label;
	});
	const panelKey = $derived(!zoned ? 'studio' : shared?.mixed ? 'mixed' : `${current?.kind ?? 'none'}/${targetKey}`);
	const defaultWheelCenter = $derived.by((): [number, number] => {
		const kb = preview.state.desk.find((d) => d.kind === 'keyboard');
		return kb ? [kb.x + kb.w / 2, kb.y + kb.h / 2] : [8.1, 3.1];
	});
	const wheelActive = $derived(zoned && current?.kind === 'wheel');
	const wheelCenter = $derived<[number, number] | null>(wheelActive && current?.kind === 'wheel' ? current.center : null);
	function handleWheelCenter(next: [number, number] | null) {
		const sameCenter =
			(next === null && wheelCenter === null) ||
			(next !== null && wheelCenter !== null && next[0] === wheelCenter[0] && next[1] === wheelCenter[1]);
		if (sameCenter) return;
		if (!canEditTarget()) return;
		replacedStudio = false;
		recordConfigChange('wheel-center');
		const dest = target.kind === 'desk' ? baseOf(config) : ensureZoneForEdit(config, target, name)?.effect;
		if (!dest || dest.kind !== 'wheel') return;
		dest.center = next ? [next[0], next[1]] : null;
	}
	const pct = (v: number) => `${Math.round(v)}%`;

	function handleDropZone() {
		replacedStudio = false;
		recordConfigChange();
		dropZone(config, target, name);
		target = { kind: 'desk' };
	}
	function handleMove(ids: string[], dx: number, dy: number) {
		if (!dx && !dy) return;
		replacedStudio = false;
		recordConfigChange(`desk-move:${ids.join(',')}`);
		moveOnDesk(config, preview.state.desk, ids, dx, dy);
	}
	function handleResetArrangement() {
		if (!Object.keys(config.desk ?? {}).length) return;
		replacedStudio = false;
		recordConfigChange();
		resetDesk(config);
	}
	function handleUndo() {
		if (undoConfig()) replacedStudio = false;
	}
	function handleRedo() {
		if (redoConfig()) replacedStudio = false;
	}

	// ---- named lighting scenes (PC-side config only, never writes onboard hardware) ----------------
	const scenes = $derived(config.scenes ?? []);
	const uniqueScenes = $derived.by(() => {
		const seen = new Set<string>();
		return scenes.filter((s) => {
			if (seen.has(s.id)) return false;
			seen.add(s.id);
			return true;
		});
	});
	const pinLabel = isMac ? 'menu bar' : 'tray';
	let saveOpen = $state(false);
	let newSceneName = $state('');
	let newScenePinned = $state(false);
	let saveSceneError = $state<string | null>(null);
	let saveNameEl = $state<HTMLInputElement | null>(null);

	let openMenuId = $state<string | null>(null);
	const menuWrapEls = new Map<string, HTMLDivElement>();
	const menuBtnEls = new Map<string, HTMLButtonElement>();
	function regWrap(node: HTMLDivElement, id: string) {
		menuWrapEls.set(id, node);
		return {
			destroy() {
				if (menuWrapEls.get(id) === node) menuWrapEls.delete(id);
			}
		};
	}
	function regBtn(node: HTMLButtonElement, id: string) {
		menuBtnEls.set(id, node);
		return {
			destroy() {
				if (menuBtnEls.get(id) === node) menuBtnEls.delete(id);
			}
		};
	}

	let renamingId = $state<string | null>(null);
	let renameDraft = $state('');
	let renameError = $state<string | null>(null);
	let renameInputEl = $state<HTMLInputElement | null>(null);

	let importOpen = $state(false);
	let importText = $state('');
	let importError = $state<string | null>(null);
	let importFileEl = $state<HTMLInputElement | null>(null);

	let lastDeletedScene = $state<{ scene: LightingScene; index: number } | null>(null);
	let sceneNotice = $state<{ warn: boolean; text: string; canUndoDelete?: boolean } | null>(null);

	const sceneSwatch = (scene: LightingScene): string | null =>
		scene.effect.kind === 'studio' ? null : swatchFor(scene.effect);

	function closeSceneMenu(restoreFocus = false) {
		const id = openMenuId;
		openMenuId = null;
		if (restoreFocus && id) menuBtnEls.get(id)?.focus();
	}

	function openSaveForm() {
		closeSceneMenu();
		importOpen = false;
		renamingId = null;
		saveSceneError = null;
		newSceneName = '';
		newScenePinned = false;
		saveOpen = true;
		requestAnimationFrame(() => saveNameEl?.focus());
	}

	function submitSaveScene(e: SubmitEvent) {
		e.preventDefault();
		if (scenes.length >= MAX_SCENES) {
			saveSceneError = `Maximum of ${MAX_SCENES} scenes reached. Delete one first.`;
			return;
		}
		const name = truncateCodePoints(newSceneName.trim(), MAX_SCENE_NAME_LEN);
		if (!name) {
			saveSceneError = 'Enter a name for this scene.';
			saveNameEl?.focus();
			return;
		}
		const created: LightingScene = {
			id: makeSceneId(name, scenes.map((s) => s.id)),
			name,
			effect: cloneEffect(config.effect),
			brightness: config.brightness,
			saturation: config.saturation,
			pinned_to_tray: newScenePinned
		};
		config.scenes = [...scenes, created];
		saveOpen = false;
		newSceneName = '';
		newScenePinned = false;
		saveSceneError = null;
		lastDeletedScene = null;
		sceneNotice = { warn: false, text: `Saved scene “${created.name}”.` };
	}

	function applyScene(scene: LightingScene) {
		closeSceneMenu();
		if (sceneMatchesConfig(scene, config)) return;
		replacedStudio = false;
		recordConfigChange();
		config.effect = cloneEffect(scene.effect);
		config.brightness = Math.min(1, Math.max(0, scene.brightness));
		config.saturation = Math.min(1, Math.max(0, scene.saturation));
		if (!zonable(config)) target = { kind: 'desk' };
	}

	function updateSceneFromCurrent(scene: LightingScene) {
		closeSceneMenu();
		config.scenes = scenes.map((s) =>
			s.id === scene.id
				? {
						...s,
						effect: cloneEffect(config.effect),
						brightness: config.brightness,
						saturation: config.saturation
					}
				: s
		);
		sceneNotice = { warn: false, text: `Updated “${scene.name}” with your current lighting.` };
	}

	function startRename(scene: LightingScene) {
		closeSceneMenu();
		saveOpen = false;
		importOpen = false;
		renamingId = scene.id;
		renameDraft = scene.name;
		renameError = null;
		requestAnimationFrame(() => {
			renameInputEl?.focus();
			renameInputEl?.select();
		});
	}

	function submitRename(e: SubmitEvent) {
		e.preventDefault();
		if (!renamingId) return;
		const nextName = truncateCodePoints(renameDraft.trim(), MAX_SCENE_NAME_LEN);
		if (!nextName) {
			renameError = 'Scene name cannot be empty.';
			renameInputEl?.focus();
			return;
		}
		config.scenes = scenes.map((s) => (s.id === renamingId ? { ...s, name: nextName } : s));
		renamingId = null;
		renameError = null;
	}

	function duplicateScene(scene: LightingScene) {
		closeSceneMenu();
		if (scenes.length >= MAX_SCENES) {
			sceneNotice = { warn: true, text: `Maximum of ${MAX_SCENES} scenes reached. Delete one before duplicating.` };
			return;
		}
		const suffix = ' copy';
		const base = truncateCodePoints(scene.name, MAX_SCENE_NAME_LEN - suffix.length).trimEnd() || 'Scene';
		const copy: LightingScene = {
			id: makeSceneId(`${base}${suffix}`, scenes.map((s) => s.id)),
			name: `${base}${suffix}`,
			effect: cloneEffect(scene.effect),
			brightness: scene.brightness,
			saturation: scene.saturation,
			pinned_to_tray: false
		};
		const idx = scenes.findIndex((s) => s.id === scene.id);
		const next = [...scenes];
		next.splice(idx < 0 ? next.length : idx + 1, 0, copy);
		config.scenes = next;
	}

	function togglePin(scene: LightingScene) {
		closeSceneMenu();
		config.scenes = scenes.map((s) => (s.id === scene.id ? { ...s, pinned_to_tray: !s.pinned_to_tray } : s));
	}

	function deleteScene(scene: LightingScene) {
		closeSceneMenu();
		if (renamingId === scene.id) renamingId = null;
		const idx = scenes.findIndex((s) => s.id === scene.id);
		if (idx < 0) return;
		lastDeletedScene = {
			scene: { ...scene, effect: cloneEffect(scene.effect) },
			index: idx
		};
		const next = scenes.filter((s) => s.id !== scene.id);
		if (next.length === 0) delete config.scenes;
		else config.scenes = next;
		sceneNotice = { warn: false, text: `Deleted “${scene.name}”`, canUndoDelete: true };
	}

	$effect(() => {
		if (lastDeletedScene && scenes.some((s) => s.id === lastDeletedScene!.scene.id)) {
			lastDeletedScene = null;
			if (sceneNotice?.canUndoDelete) sceneNotice = null;
		}
	});

	function undoDeleteScene() {
		if (!lastDeletedScene) return;
		const { scene, index } = lastDeletedScene;
		lastDeletedScene = null;
		if (scenes.some((s) => s.id === scene.id)) {
			sceneNotice = null;
			return;
		}
		if (scenes.length >= MAX_SCENES) {
			sceneNotice = { warn: true, text: `Maximum of ${MAX_SCENES} scenes reached; couldn’t restore “${scene.name}”.` };
			return;
		}
		const next = [...scenes];
		const insertAt = Math.min(Math.max(0, index), next.length);
		next.splice(insertAt, 0, scene);
		config.scenes = next;
		sceneNotice = null;
	}

	function triggerDownload(filename: string, contents: string) {
		const blob = new Blob([contents], { type: 'application/json' });
		const url = URL.createObjectURL(blob);
		const a = document.createElement('a');
		a.href = url;
		a.download = filename;
		document.body.appendChild(a);
		a.click();
		a.remove();
		URL.revokeObjectURL(url);
	}

	function downloadValidatedScenes(filename: string, list: LightingScene[], multi: boolean) {
		const json = exportScenesJson(list);
		if (new TextEncoder().encode(json).length > MAX_IMPORT_BYTES) {
			sceneNotice = {
				warn: true,
				text: multi
					? 'Export exceeds the 16 MB import limit. Export scenes individually instead.'
					: 'This scene exceeds the 16 MB export/import limit.'
			};
			return;
		}
		try {
			parseImportedScenes(json, deskIds, []);
		} catch (e) {
			sceneNotice = {
				warn: true,
				text: `Couldn’t export a reimportable scene file: ${e instanceof Error ? e.message : String(e)}`
			};
			return;
		}
		triggerDownload(filename, json);
	}

	function exportScene(scene: LightingScene) {
		closeSceneMenu();
		const slug =
			scene.name
				.toLowerCase()
				.replace(/[^a-z0-9]+/g, '-')
				.replace(/^-+|-+$/g, '')
				.slice(0, 48) || 'scene';
		downloadValidatedScenes(`${slug}.json`, [scene], false);
	}

	function exportAllScenes() {
		if (!scenes.length) return;
		downloadValidatedScenes('uncoil-scenes.json', scenes, true);
	}

	function openImportForm() {
		closeSceneMenu();
		saveOpen = false;
		renamingId = null;
		importError = null;
		importText = '';
		importOpen = true;
	}

	function applyImportRaw(raw: string) {
		importError = null;
		try {
			const { scenes: imported, disconnectedIds } = parseImportedScenes(
				raw,
				deskIds,
				scenes.map((s) => s.id)
			);
			if (scenes.length + imported.length > MAX_SCENES) {
				importError = `Importing ${imported.length} would exceed the maximum of ${MAX_SCENES} scenes (${scenes.length} saved now).`;
				return;
			}
			config.scenes = [...scenes, ...imported];
			importOpen = false;
			importText = '';
			lastDeletedScene = null;
			if (disconnectedIds.length > 0) {
				const labels = joinWords(disconnectedIds.map(formatDeviceId));
				const noun = imported.length === 1 ? 'scene' : 'scenes';
				const refVerb = disconnectedIds.length === 1 ? 'isn’t' : 'aren’t';
				sceneNotice = {
					warn: true,
					text: `Imported ${imported.length} ${noun}. Studio layers reference ${labels}, which ${refVerb} connected right now.`
				};
			} else {
				sceneNotice = {
					warn: false,
					text: `Imported ${imported.length} ${imported.length === 1 ? 'scene' : 'scenes'}.`
				};
			}
		} catch (e) {
			importError = e instanceof Error ? e.message : String(e);
		}
	}

	async function onImportFile(e: Event) {
		const input = e.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		input.value = '';
		if (!file) return;
		if (file.size > MAX_IMPORT_BYTES) {
			importError = 'Scene file is too large (maximum 16 MB).';
			return;
		}
		try {
			const text = await file.text();
			applyImportRaw(text);
		} catch {
			importError = 'Couldn’t read that file.';
		}
	}

	function onSceneWindowPointerdown(e: PointerEvent) {
		if (!openMenuId) return;
		const wrap = menuWrapEls.get(openMenuId);
		if (wrap && !wrap.contains(e.target as Node)) {
			openMenuId = null;
		}
	}

	function onSceneWindowKeydown(e: KeyboardEvent) {
		if (e.key !== 'Escape') return;
		if (openMenuId) {
			closeSceneMenu(true);
			e.preventDefault();
		} else if (renamingId) {
			renamingId = null;
			renameError = null;
			e.preventDefault();
		}
	}
</script>

<svelte:window
	onpointerdown={onSceneWindowPointerdown}
	onpointerup={() => (dragCheckpointed = false)}
	onpointercancel={() => (dragCheckpointed = false)}
	onkeydown={onSceneWindowKeydown}
/>

<Workspace title={pageTitle('lighting')} scope="computer" subtitle="One effect across your desk, or a different one per device. Changes apply as you make them." panelLabel="Effect settings">
	{#snippet tools()}
		{#if target.kind === 'lights'}
			<span class="hint">
				{#if selectionTool === 'marquee'}Drag a box to select lights · Shift adds · Alt removes{:else}Click or drag to {brushMode === 'add' ? 'add' : 'remove'} lights{/if}
			</span>
		{/if}
		<div class="history-tools" role="group" aria-label="Edit history">
			<button class="btn-quiet history-btn" type="button" disabled={!canUndo()} title={isMac ? 'Undo (⌘Z)' : 'Undo (Ctrl+Z)'} onclick={handleUndo}>
				<Undo2 size={14} />Undo
			</button>
			<button class="btn-quiet history-btn" type="button" disabled={!canRedo()} title={isMac ? 'Redo (⇧⌘Z)' : 'Redo (Ctrl+Shift+Z)'} onclick={handleRedo}>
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
			chosen={chosenIds}
			paused={preview.state.paused}
			onpause={preview.togglePause}
			selectionTool={zoned && target.kind === 'lights' ? selectionTool : 'brush'}
			wheelPassive={zoned && target.kind === 'lights'}
			onpick={zoned && target.kind === 'lights' && selectionTool === 'brush' ? pick : undefined}
			onmarquee={zoned && target.kind === 'lights' && selectionTool === 'marquee' ? handleMarquee : undefined}
			ondevice={zoned && target.kind !== 'lights' ? clickDevice : undefined}
			pickLabel={target.kind === 'lights'
				? selectionTool === 'marquee'
					? 'Your desk. Drag a rectangle to select lights; Shift adds and Alt removes.'
					: `Your desk. Click or drag to ${brushMode === 'add' ? 'add' : 'remove'} lights.`
				: `Your desk. Click a device to give it its own effect; ${isMac ? 'Cmd-click' : 'Ctrl-click'} to add another.`}
			onmove={handleMove}
			onreset={handleResetArrangement}
			wheelCenter={wheelActive ? wheelCenter : undefined}
			onwheelcenter={wheelActive ? handleWheelCenter : undefined}
		/>
	</div>

	{#if hwOverrides.length}
		<div class="override-bar" role="status" aria-label="Devices running built-in effects">
			{#each hwOverrides as d (d.id)}
				<div class="override-row">
					<span class="override-badge">Built-in effect running</span>
					<span class="override-text"><b>{shortName(d.name)}</b> is running its built-in {hwLabel(d.hw_effect!).toLowerCase()} effect instead of desk lighting.</span>
					<button type="button" class="btn-quiet override-btn" disabled={!!rejoining[d.id]} onclick={() => rejoinDesk(d.id)}>
						{rejoining[d.id] ? 'Rejoining…' : 'Rejoin desk lighting'}
					</button>
				</div>
			{/each}
			{#if rejoinError}<p class="outcome bad override-err" role="alert">{rejoinError}</p>{/if}
		</div>
	{/if}

	{#if zoned}
		<div class="zones" role="group" aria-label="What the effect lights">
			<button type="button" class="chip" aria-pressed={target.kind === 'desk'} onclick={() => choose({ kind: 'desk' })}>
				<span class="dot" style:background={swatchFor(baseOf(config))}></span>Whole desk
			</button>
			{#each chips as c (c.key)}
				{@const own = c.ids.some((id) => hasOwnZone(config, id))}
				{@const chipMixed = c.ids.length > 1 && c.ids.some((id) => !effectsEqual(effectOn(config, id), effectOn(config, c.ids[0])))}
				<button
					type="button"
					class="chip"
					aria-pressed={chipOn(c.ids)}
					onclick={(e) => toggle(c.ids, e.ctrlKey || e.shiftKey || e.metaKey)}
					title={chipMixed ? `${c.label} uses mixed effects` : own ? `${c.label} has its own effect` : `${c.label} follows the desk`}
				>
					<span class="dot" class:follows={!own} class:mixed-dot={chipMixed} style:background={chipMixed ? undefined : swatchFor(effectOn(config, c.ids[0]))}></span>{c.label}
				</button>
			{/each}
			{#if preview.state.desk.length > 0}
				<button type="button" class="chip" aria-pressed={target.kind === 'lights'} onclick={() => choose(target.kind === 'lights' ? { kind: 'desk' } : { kind: 'lights' })}>
					<Paintbrush size={13} />Pick lights
				</button>
				<span class="hint zones-hint">Or click a device on the desk; {isMac ? 'Cmd-click' : 'Ctrl-click'} to choose several</span>
			{/if}
		</div>
		{#if target.kind === 'lights' && preview.state.desk.length > 0}
			<div class="pick-toolkit" role="group" aria-label="Light selection tools" in:fade={{ duration: ms(120) }}>
				<div class="pick-tool-seg">
					<Segmented
						label="Selection tool"
						options={[
							{ value: 'brush' as const, label: 'Brush' },
							{ value: 'marquee' as const, label: 'Marquee' }
						]}
						value={selectionTool}
						onchange={(t) => (selectionTool = t)}
					/>
				</div>
				{#if selectionTool === 'brush'}
					<div class="pick-mode-seg">
						<Segmented
							label="Brush mode"
							options={[
								{ value: 'add' as const, label: 'Add' },
								{ value: 'remove' as const, label: 'Remove' }
							]}
							value={brushMode}
							onchange={(m) => (brushMode = m)}
						/>
					</div>
				{/if}
				<div class="pick-presets">
					{#each availablePresets as p (p.id)}
						<button type="button" class="mini-chip" disabled={lightsBlocked} aria-pressed={presetActive(p.id)} onclick={() => applyPreset(p.id)}>{p.label}</button>
					{/each}
					<button type="button" class="mini-chip" disabled={lightsBlocked} onclick={handleInvertLights}>Invert</button>
					<button type="button" class="mini-chip" disabled={!zone || !lightsOf(zone.mask).length} onclick={handleClearLights}>Clear</button>
				</div>
				{#if lightsBlocked}
					<p class="note" role="status">Maximum of 64 layers reached. Open Studio to remove or combine layers first.</p>
				{/if}
				{#if pickableDevices.length > 0}
					<details class="pick-light-list">
						<summary>Pick lights from a list ({zone ? lightsOf(zone.mask).length : 0} selected)</summary>
						<div class="pick-light-groups">
							{#each pickableDevices as d (d.id)}
								<div class="pick-light-group">
									<p class="pick-group-name">{name(d.id)}</p>
									<div class="pick-light-checks">
										{#each d.shapes as s (s.name)}
											<label class="pick-light-check">
												<input
													type="checkbox"
													disabled={lightsBlocked}
													checked={zone ? hasLight(zone.mask, [d.id, s.name]) : false}
													onchange={(e) => toggleSingleLight([d.id, s.name], e.currentTarget)}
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

	{#if unlitDevices.length}
		<p class="unlit-note">
			{joinWords(unlitDevices.map((d) => shortName(d.name)))} {unlitDevices.length === 1 ? "has no lighting, so it isn't" : "have no lighting, so they aren't"} shown on the desk.
		</p>
	{/if}

	{#if replacedStudio}
		<div class="notice-banner" role="status" in:fade={{ duration: ms(140) }}>
			<span>Replaced Studio composition · <button type="button" class="inline-link" onclick={handleUndo}>Undo</button></span>
			<button type="button" class="banner-close" aria-label="Dismiss notice" onclick={() => (replacedStudio = false)}>
				<X size={14} />
			</button>
		</div>
	{/if}

	<section class="scenes-section" aria-labelledby="scenes-title">
		<div class="scenes-head">
			<h2 id="scenes-title" class="section-title">Scenes</h2>
			<div class="scenes-actions">
				<button type="button" class="btn-quiet scene-action-btn" onclick={openSaveForm}>
					<BookmarkPlus size={13} />Save scene
				</button>
				<button type="button" class="btn-quiet scene-action-btn" onclick={openImportForm}>
					<Upload size={13} />Import
				</button>
				{#if scenes.length > 0}
					<button type="button" class="btn-quiet scene-action-btn" onclick={exportAllScenes}>
						<Download size={13} />Export
					</button>
				{/if}
			</div>
		</div>

		{#if uniqueScenes.length > 0}
			<div class="scene-list" role="list" aria-label="Saved scenes">
				{#each uniqueScenes as scene (scene.id)}
					{@const active = sceneMatchesConfig(scene, config)}
					{@const swatch = sceneSwatch(scene)}
					{#if renamingId === scene.id}
						<form class="scene-rename-form" onsubmit={submitRename}>
							<input
								bind:this={renameInputEl}
								class="input scene-rename-input"
								type="text"
								maxlength={MAX_SCENE_NAME_LEN}
								aria-label="New name for {scene.name}"
								bind:value={renameDraft}
							/>
							<button type="submit" class="btn scene-form-btn">Save</button>
							<button
								type="button"
								class="btn-quiet scene-form-btn"
								onclick={() => {
									renamingId = null;
									renameError = null;
								}}>Cancel</button
							>
						</form>
					{:else}
						<div
							class="scene-pill-wrap"
							class:active
							role="listitem"
							use:regWrap={scene.id}
						>
							<button
								type="button"
								class="scene-pill"
								aria-pressed={active}
								title={scene.pinned_to_tray ? `${scene.name} · Pinned to ${pinLabel}` : scene.name}
								onclick={() => applyScene(scene)}
							>
								{#if swatch !== null}
									<span class="dot" style:background={swatch}></span>
								{:else}
									<span class="scene-studio-icon" aria-hidden="true"><Layers size={12} strokeWidth={1.75} /></span>
								{/if}
								<span class="scene-name">{scene.name}</span>
								{#if scene.pinned_to_tray}
									<span class="scene-pin" aria-label="Pinned to {pinLabel}"><Pin size={11} strokeWidth={1.9} /></span>
								{/if}
							</button>
							<button
								use:regBtn={scene.id}
								type="button"
								class="scene-menu-btn"
								aria-label="Actions for {scene.name}"
								aria-expanded={openMenuId === scene.id}
								aria-haspopup="menu"
								onclick={() => (openMenuId = openMenuId === scene.id ? null : scene.id)}
							>
								<Ellipsis size={14} />
							</button>
							{#if openMenuId === scene.id}
								<div class="scene-menu" role="menu" aria-label="{scene.name} actions" in:fade={{ duration: ms(120) }}>
									<button type="button" role="menuitem" class="scene-menu-item" onclick={() => updateSceneFromCurrent(scene)}>
										<RefreshCw size={13} />Update with current lighting
									</button>
									<button type="button" role="menuitem" class="scene-menu-item" onclick={() => startRename(scene)}>
										<Pencil size={13} />Rename
									</button>
									<button type="button" role="menuitem" class="scene-menu-item" onclick={() => duplicateScene(scene)}>
										<Copy size={13} />Duplicate
									</button>
									<button type="button" role="menuitem" class="scene-menu-item" onclick={() => togglePin(scene)}>
										{#if scene.pinned_to_tray}
											<PinOff size={13} />Unpin from {pinLabel}
										{:else}
											<Pin size={13} />Pin to {pinLabel}
										{/if}
									</button>
									<button type="button" role="menuitem" class="scene-menu-item" onclick={() => exportScene(scene)}>
										<Download size={13} />Export JSON
									</button>
									<div class="scene-menu-sep" role="separator"></div>
									<button type="button" role="menuitem" class="scene-menu-item" onclick={() => deleteScene(scene)}>
										<Trash2 size={13} />Delete
									</button>
								</div>
							{/if}
						</div>
					{/if}
				{/each}
			</div>
			{#if renameError}
				<p class="outcome bad scene-err" role="alert">{renameError}</p>
			{/if}
		{:else if !saveOpen && !importOpen}
			<p class="hint scenes-empty">Save the current desk lighting as a scene to switch back quickly or pin it to the {pinLabel}.</p>
		{/if}

		{#if saveOpen}
			<form class="scene-panel" onsubmit={submitSaveScene} in:fade={{ duration: ms(140) }}>
				<div class="scene-panel-row">
					<input
						bind:this={saveNameEl}
						class="input scene-name-input"
						type="text"
						maxlength={MAX_SCENE_NAME_LEN}
						placeholder="Scene name, e.g. Late night"
						aria-label="Scene name"
						bind:value={newSceneName}
					/>
					<button type="submit" class="btn scene-form-btn">Save</button>
					<button
						type="button"
						class="btn-quiet scene-form-btn"
						onclick={() => {
							saveOpen = false;
							saveSceneError = null;
						}}>Cancel</button
					>
				</div>
				<Toggle label="Pin to {pinLabel}" bind:checked={newScenePinned} />
				{#if saveSceneError}
					<p class="outcome bad scene-err" role="alert">{saveSceneError}</p>
				{/if}
			</form>
		{/if}

		{#if importOpen}
			<div class="scene-panel" in:fade={{ duration: ms(140) }}>
				<div class="scene-import-top">
					<span class="hint">Import a scene JSON file or paste its contents below.</span>
					<button type="button" class="btn-quiet scene-form-btn" onclick={() => importFileEl?.click()}>
						<Upload size={13} />Choose JSON file
					</button>
					<input
						bind:this={importFileEl}
						class="sr-only"
						type="file"
						accept=".json,application/json"
						onchange={onImportFile}
					/>
				</div>
				<textarea
					class="input scene-textarea selectable"
					rows={4}
					placeholder={'{ "version": 1, "scenes": [...] }'}
					aria-label="Scene JSON"
					bind:value={importText}
				></textarea>
				<div class="scene-import-actions">
					<button type="button" class="btn scene-form-btn" disabled={!importText.trim()} onclick={() => applyImportRaw(importText)}>
						Import scenes
					</button>
					<button
						type="button"
						class="btn-quiet scene-form-btn"
						onclick={() => {
							importOpen = false;
							importError = null;
						}}>Cancel</button
					>
				</div>
				{#if importError}
					<p class="outcome bad scene-err" role="alert">{importError}</p>
				{/if}
			</div>
		{/if}

		{#if sceneNotice}
			<div class="notice-banner" class:warn-banner={sceneNotice.warn} role="status" in:fade={{ duration: ms(140) }}>
				<span>
					{sceneNotice.text}
					{#if sceneNotice.canUndoDelete && lastDeletedScene}
						· <button type="button" class="inline-link" onclick={undoDeleteScene}>Undo</button>
					{/if}
				</span>
				<button type="button" class="banner-close" aria-label="Dismiss notice" onclick={() => (sceneNotice = null)}>
					<X size={14} />
				</button>
			</div>
		{/if}
	</section>

	<section aria-labelledby="effect-title">
		<h2 id="effect-title" class="section-title">Effect</h2>
		<div class="cards" bind:this={cardsEl} role="radiogroup" aria-labelledby="effect-title">
			{#each EFFECTS as e, i (e.kind)}
				{@const shown = current?.kind === e.kind ? current : (remembered.get(e.kind) ?? e.make())}
				<button
					bind:this={cardEls[i]}
					type="button"
					class="card"
					role="radio"
					aria-checked={current?.kind === e.kind}
					tabindex={i === effectTabStop ? 0 : -1}
					title={e.note}
					onfocus={() => (focusedEffectIndex = i)}
					onpointerenter={() => (hoveredEffect = e.kind)}
					onpointerleave={() => {
						if (hoveredEffect === e.kind) hoveredEffect = null;
					}}
					onclick={() => setKind(e.kind)}
					onkeydown={(ev) => onEffectKeydown(ev, i)}
				>
					<span class="swatch"><EffectSwatch effect={shown} active={current?.kind === e.kind || hoveredEffect === e.kind} paused={preview.state.paused} /></span>
					<span class="name">{e.label}</span>
					<span class="note">{e.note}</span>
				</button>
			{/each}
		</div>
		<button type="button" class="studio-card" class:active={!zoned} onclick={onstudio}>
			<span class="studio-swatch"><Layers size={18} strokeWidth={1.6} /></span>
			<span class="studio-copy">
				<span class="studio-title">Studio{#if !zoned}<span class="studio-tag">Active</span>{/if}</span>
				<span class="note">Layer effects and paint lights yourself</span>
			</span>
			<span class="studio-arrow" aria-hidden="true"><ChevronRight size={16} /></span>
		</button>
	</section>

	{#snippet panel()}
		{#key panelKey}
			<div class="settings" in:fade={{ duration: ms(160) }}>
				{#if targetBlocked || zoneLimitNote}
					<p class="note" role="status">{zoneLimitNote ?? 'Maximum of 64 layers reached. Open Studio to remove or combine layers first.'}</p>
				{/if}
				{#if !zoned}
					<h2 class="section-title">Studio</h2>
					<p class="note">Your desk is running a layered Studio composition{config.effect.kind === 'studio' ? ` with ${config.effect.layers.length} ${config.effect.layers.length === 1 ? 'layer' : 'layers'}` : ''}. Pick an effect on the left to replace it, or keep editing it.</p>
					<button type="button" class="btn" onclick={onstudio}><Layers size={14} />Open Studio</button>
				{:else if shared?.mixed}
					<div class="head">
						<h2 class="section-title">Mixed effects</h2>
						<p class="where">{where}</p>
					</div>
					<p class="note">These devices use different effects. Pick an effect on the left to apply it to all of them.</p>
					<ul class="mixed-list" aria-label="Effects on selected devices">
						{#each mixedItems as item (item.key)}
							<li>
								<span class="dot" class:mixed-dot={item.effectLabel === 'Mixed effects'} style:background={item.effectLabel === 'Mixed effects' ? undefined : swatchFor(item.effect)}></span>
								<span class="mixed-name">{item.label}</span>
								<span class="mixed-effect">{item.effectLabel}</span>
							</li>
						{/each}
					</ul>
					{#if customZone}
						<button type="button" class="btn-quiet" onclick={handleDropZone}>
							<RotateCcw size={14} />Use the desk's effect
						</button>
					{/if}
				{:else if current}
					<div class="head">
						<h2 class="section-title">{info?.label}</h2>
						<p class="where">{where}</p>
					</div>
					<div class="effect-wrap" class:blocked={targetBlocked} inert={targetBlocked}>
						<EffectSettings effect={editableEffect} {defaultWheelCenter} />
					</div>
					{#if needsKeys}
						<Toggle label="Simulate typing in the preview" bind:checked={preview.state.simulateTyping} />
					{/if}
					{#if target.kind !== 'desk' && customZone}
						<button type="button" class="btn-quiet" onclick={handleDropZone}>
							<RotateCcw size={14} />{target.kind === 'lights' ? 'Drop the picked lights' : "Use the desk's effect"}
						</button>
					{/if}
				{/if}
				{#if config.effect.kind !== 'off'}
					<div class="divider"></div>
					<div class="whole-desk">
						<div class="head">
							<h2 class="section-title">Whole desk</h2>
							{#if target.kind !== 'desk'}<p class="where">Applies to every lit device</p>{/if}
						</div>
						<Slider
							label="Brightness"
							min={0}
							max={100}
							bind:value={() => Math.round(config.brightness * 100), (v) => {
								const next = v / 100;
								if (next === config.brightness) return;
								replacedStudio = false;
								recordConfigChange('lighting:brightness');
								config.brightness = next;
							}}
							format={pct}
						/>
						<Slider
							label="Saturation"
							min={0}
							max={100}
							disabled={!deskUsesSat}
							hint={satHint}
							bind:value={() => Math.round(config.saturation * 100), (v) => {
								const next = v / 100;
								if (next === config.saturation) return;
								replacedStudio = false;
								recordConfigChange('lighting:saturation');
								config.saturation = next;
							}}
							format={pct}
							ends={['White', 'Vivid']}
						/>
					</div>
				{/if}
			</div>
		{/key}
	{/snippet}
</Workspace>

<style>
	/* The desk's own proportions (mat plus margin), so there is no empty band above or below it. */
	.stage-desk {
		width: 100%;
		aspect-ratio: 2.56;
		max-height: 40vh;
	}
	section {
		display: grid;
		gap: 10px;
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
	.zones {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 6px;
	}
	.zones-hint {
		margin-left: 6px;
	}
	.pick-toolkit {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 10px;
		margin-top: -6px;
		padding: 8px 10px;
		border: var(--hair);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
	}
	.pick-tool-seg {
		width: 156px;
		flex: none;
	}
	.pick-mode-seg {
		width: 136px;
		flex: none;
	}
	.pick-presets {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 5px;
		flex: 1 1 220px;
		min-width: 0;
	}
	.mini-chip {
		height: 28px;
		padding: 0 10px;
		border: var(--hair-strong);
		border-radius: 999px;
		background: var(--color-raised);
		color: var(--color-ink-2);
		font-size: 12px;
		font-weight: 500;
		transition:
			background-color var(--t-fast) var(--ease),
			border-color var(--t-fast) var(--ease),
			color var(--t-fast) var(--ease);
	}
	.mini-chip:hover:not(:disabled) {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.mini-chip[aria-pressed='true'] {
		border-color: var(--color-select);
		color: var(--color-ink);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	.mini-chip:disabled {
		opacity: 0.4;
	}
	.pick-light-list {
		flex: 1 1 100%;
		padding-top: 6px;
		border-top: var(--hair);
		font-size: 12px;
	}
	.pick-light-list summary {
		cursor: pointer;
		color: var(--color-ink-2);
		font-weight: 500;
		user-select: none;
	}
	.pick-light-groups {
		display: grid;
		gap: 10px;
		margin-top: 8px;
		max-height: 220px;
		overflow-y: auto;
	}
	.pick-light-group {
		display: grid;
		gap: 4px;
	}
	.pick-group-name {
		margin: 0;
		color: var(--color-ink-3);
		font-weight: 600;
	}
	.pick-light-checks {
		display: flex;
		flex-wrap: wrap;
		gap: 4px 10px;
	}
	.pick-light-check {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		color: var(--color-ink-2);
	}
	.override-bar {
		display: grid;
		gap: 8px;
		padding: 10px 12px 10px 14px;
		border: var(--hair-strong);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
	}
	.override-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px 10px;
	}
	.override-badge {
		padding: 1px 7px;
		border: var(--hair-strong);
		border-radius: var(--radius-sm);
		background: var(--color-raised);
		color: var(--color-ink-2);
		font-size: 11px;
		font-weight: 600;
		line-height: 16px;
		white-space: nowrap;
	}
	.override-text {
		flex: 1 1 220px;
		min-width: 0;
		color: var(--color-ink-2);
		font-size: 12.5px;
		line-height: 1.4;
	}
	.override-text b {
		color: var(--color-ink);
		font-weight: 600;
	}
	.override-btn {
		height: 30px;
		padding: 0 12px;
		font-size: 12px;
	}
	.override-err {
		margin: 0;
	}
	.unlit-note {
		margin: -10px 0 0;
		color: var(--color-ink-3);
		font-size: 12px;
	}
	.chip {
		display: inline-flex;
		align-items: center;
		gap: 7px;
		height: 30px;
		padding: 0 12px 0 9px;
		border: 1px solid var(--color-seam-2);
		border-radius: 999px;
		background: var(--color-surface);
		font-weight: 500;
		transition:
			background-color var(--t-mid) var(--ease),
			border-color var(--t-mid) var(--ease);
	}
	.chip:hover {
		background: var(--color-surface-2);
	}
	.chip[aria-pressed='true'] {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	/* a gel chip: the effect this device shows; faded when it just follows the desk */
	.dot {
		width: 10px;
		height: 14px;
		border-radius: 2px;
		box-shadow: inset 0 0 0 1px rgb(0 0 0 / 0.15);
		flex: none;
	}
	.dot.follows {
		opacity: 0.45;
	}
	.dot.mixed-dot {
		background: repeating-linear-gradient(180deg, var(--color-ink-3) 0 3px, var(--color-surface-2) 3px 6px);
	}
	.notice-banner {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 12px;
		padding: 8px 10px 8px 14px;
		border: var(--hair-strong);
		border-radius: var(--radius);
		background: var(--color-surface);
		color: var(--color-ink-2);
		font-size: 12.5px;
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
	.banner-close {
		display: grid;
		place-items: center;
		width: 24px;
		height: 24px;
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		color: var(--color-ink-3);
	}
	.banner-close:hover {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.notice-banner.warn-banner {
		border-color: var(--color-warn);
		color: var(--color-warn);
	}
	.scenes-section {
		display: grid;
		gap: 8px;
	}
	.scenes-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
	}
	.scenes-actions {
		display: inline-flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 6px;
	}
	.scene-action-btn,
	.scene-form-btn {
		height: 28px;
		padding: 0 10px;
		font-size: 12px;
	}
	.scenes-empty {
		margin: 0;
	}
	.scene-list {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 6px;
	}
	.scene-pill-wrap {
		position: relative;
		display: inline-flex;
		align-items: center;
		border: 1px solid var(--color-seam-2);
		border-radius: 999px;
		background: var(--color-surface);
		transition:
			background-color var(--t-mid) var(--ease),
			border-color var(--t-mid) var(--ease);
	}
	.scene-pill-wrap:hover {
		background: var(--color-surface-2);
	}
	.scene-pill-wrap.active {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	.scene-pill {
		display: inline-flex;
		align-items: center;
		gap: 7px;
		height: 28px;
		padding: 0 6px 0 9px;
		border: 0;
		border-radius: 999px 0 0 999px;
		background: none;
		color: var(--color-ink);
		font-size: 12.5px;
		font-weight: 500;
		max-width: 240px;
	}
	.scene-name {
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.scene-studio-icon,
	.scene-pin {
		display: inline-flex;
		align-items: center;
		color: var(--color-ink-3);
		flex: none;
	}
	.scene-menu-btn {
		display: grid;
		place-items: center;
		width: 26px;
		height: 28px;
		padding: 0 2px 0 0;
		border: 0;
		border-left: var(--hair);
		border-radius: 0 999px 999px 0;
		background: none;
		color: var(--color-ink-3);
	}
	.scene-menu-btn:hover,
	.scene-menu-btn[aria-expanded='true'] {
		color: var(--color-ink);
	}
	.scene-menu {
		position: absolute;
		top: calc(100% + 5px);
		left: 0;
		z-index: 30;
		display: grid;
		gap: 2px;
		min-width: 216px;
		padding: 4px;
		border: var(--hair-strong);
		border-radius: var(--radius);
		background: var(--color-surface);
		box-shadow: var(--shadow-pop);
	}
	.scene-menu-item {
		display: flex;
		align-items: center;
		gap: 8px;
		height: 30px;
		padding: 0 10px;
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		color: var(--color-ink-2);
		font-size: 12.5px;
		font-weight: 500;
		text-align: left;
		white-space: nowrap;
	}
	.scene-menu-item:hover {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.scene-menu-sep {
		height: 1px;
		margin: 2px 4px;
		background: var(--color-seam);
	}
	.scene-rename-form {
		display: inline-flex;
		align-items: center;
		gap: 6px;
	}
	.scene-rename-input {
		width: 190px;
		height: 28px;
		font-size: 12.5px;
	}
	.scene-panel {
		display: grid;
		gap: 10px;
		padding: 12px 14px;
		border: var(--hair);
		border-radius: var(--radius-lg);
		background: var(--color-raised);
	}
	.scene-panel-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px;
	}
	.scene-name-input {
		flex: 1 1 220px;
		min-width: 0;
		height: 30px;
		font-size: 12.5px;
	}
	.scene-import-top {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
	}
	.scene-textarea {
		height: auto;
		min-height: 84px;
		padding: 8px 10px;
		font-family: ui-monospace, SFMono-Regular, Menlo, monospace;
		font-size: 12px;
		line-height: 1.4;
		resize: vertical;
	}
	.scene-import-actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 8px;
	}
	.scene-err {
		margin: 0;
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
	.cards {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(128px, 1fr));
		gap: 8px;
	}
	.card {
		display: grid;
		align-content: start;
		gap: 2px;
		padding: 6px 6px 9px;
		border: 1px solid var(--color-seam);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
		text-align: left;
		transition:
			border-color var(--t-mid) var(--ease),
			box-shadow var(--t-mid) var(--ease);
	}
	.card:hover {
		border-color: var(--color-seam-2);
	}
	.card[aria-checked='true'] {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	.swatch {
		display: block;
		height: 44px;
		margin-bottom: 5px;
		border-radius: var(--radius-sm);
	}
	.studio-card {
		display: flex;
		align-items: center;
		gap: 12px;
		padding: 8px 12px 8px 8px;
		border: 1px solid var(--color-seam);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
		text-align: left;
		transition:
			border-color var(--t-mid) var(--ease),
			box-shadow var(--t-mid) var(--ease);
	}
	.studio-card:hover {
		border-color: var(--color-seam-2);
	}
	.studio-card.active {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	.studio-swatch {
		display: grid;
		place-items: center;
		width: 44px;
		height: 36px;
		flex: none;
		border-radius: var(--radius-sm);
		background: var(--color-surface-2);
		color: var(--color-ink-2);
	}
	.studio-copy {
		display: grid;
		gap: 1px;
		flex: 1;
		min-width: 0;
	}
	.studio-title {
		display: inline-flex;
		align-items: center;
		gap: 8px;
		font-weight: 600;
	}
	.studio-tag {
		padding: 0 6px;
		border: var(--hair-strong);
		border-radius: var(--radius-sm);
		color: var(--color-ink-2);
		font-size: 11px;
		font-weight: 500;
		line-height: 16px;
	}
	.studio-copy .note {
		padding: 0;
	}
	.studio-arrow {
		display: grid;
		place-items: center;
		color: var(--color-ink-4);
		flex: none;
	}
	.whole-desk {
		display: grid;
		gap: 18px;
	}
	.name {
		padding: 0 3px;
		font-weight: 600;
	}
	.note {
		padding: 0 3px;
		color: var(--color-ink-3);
		font-size: 11.5px;
		line-height: 1.35;
	}
	.settings {
		display: grid;
		gap: 18px;
	}
	.settings > .note {
		padding: 0;
		font-size: 12px;
	}
	.head {
		display: grid;
		gap: 2px;
	}
	.where {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
	}
	.mixed-list {
		display: grid;
		gap: 6px;
		margin: 0;
		padding: 0;
		list-style: none;
	}
	.mixed-list li {
		display: flex;
		align-items: center;
		gap: 8px;
		padding: 7px 10px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-surface);
		font-size: 12px;
	}
	.mixed-name {
		font-weight: 600;
		color: var(--color-ink);
		margin-right: auto;
	}
	.mixed-effect {
		color: var(--color-ink-3);
	}
	.divider {
		height: 1px;
		background: var(--color-seam);
	}
	.effect-wrap.blocked {
		opacity: 0.45;
	}
</style>
