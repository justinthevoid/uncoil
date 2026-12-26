<script lang="ts" module>
	import type { Layer } from '#lib/types.ts';

	const lastLayerByDevice = new Map<string, Layer>();
</script>

<script lang="ts">
	import { onMount, tick, untrack } from 'svelte';
	import { fade } from 'svelte/transition';
	import { Keyboard as KeyboardIcon, Search } from '@lucide/svelte';
	import Workspace from '#lib/components/Workspace.svelte';
	import { pageTitle } from '#lib/pages.ts';
	import Segmented from '#lib/components/Segmented.svelte';
	import WriteReviewDrawer, { type StagedWriteItem, type StagedWriteOutcome } from '#lib/components/WriteReviewDrawer.svelte';
	import PipeUnavailable from '#lib/components/PipeUnavailable.svelte';
	import Keyboard, { legendFor, type Cap } from '#lib/components/Keyboard.svelte';
	import MouseDiagram from '#lib/components/MouseDiagram.svelte';
	import GenericMouse from '#lib/components/GenericMouse.svelte';
	import { mouseArt } from '#lib/art/mice.ts';
	import CheckNotice from '#lib/components/CheckNotice.svelte';
	import { daemon, getDesk } from '#lib/api.ts';
	import { pipe, loadDevices, errorText, experimentalBadge, shortName } from '#lib/daemon.svelte.ts';
	import { deskSources } from '#lib/state.svelte.ts';
	import { locked } from '#lib/checks.ts';
	import {
		GEL_NAMES,
		KEY_GROUPS,
		MODIFIERS,
		MOUSE_BUTTONS,
		actionName,
		describeFunction,
		friendlyKeyName,
		gelFor,
		keyTitle,
		modifierFromCode,
		orderModifiers,
		parseSpec,
		searchAliasesFor,
		shortLabel,
		specialActionsFor,
		toSpec,
		usageFromCode,
		type Gel,
		type Mapping
	} from '#lib/keys.ts';
	import { ms } from '#lib/motion.ts';
	import type { Capabilities, Config, DeskDevice, DeviceKind, Feature, FeatureCheck, KeyInfo, KeyMapping, ProfileInfo, WriteResult } from '#lib/types.ts';

	type StagedKeyEdit =
		| { kind: 'set'; spec: string; key: KeyMapping }
		| { kind: 'reset'; key: KeyMapping; target: string | null };

	let { config, deviceId }: { config: Config; deviceId: string } = $props();
	const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);

	const SPECIAL_FN = /^(razer|media|macro|off|power|profile|dpi|lighting|shortcut)\b/;

	let desk = $state<DeskDevice[]>([]);
	let layer = $state<Layer>('normal');
	let caps = $state<Capabilities | null>(null);
	let profiles = $state<ProfileInfo | null>(null);
	let selectedProfile = $state<number | null>(null);
	let profileNeeded = $state(false);
	let rows = $state<KeyMapping[]>([]);
	let normal = $state<KeyMapping[]>([]);
	let loadedProfile = $state<number | null>(null);
	let loadedLayer = $state<Layer | null>(null);
	let hasLoaded = $state(false);
	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let selectedId = $state<number | null>(null);
	let staged = $state<Map<number, StagedKeyEdit>>(new Map());
	let batchResults = $state<StagedWriteOutcome[] | null>(null);
	let loadToken = 0;
	let dataFresh = $state(false);
	let profilesFresh = $state(false);
	let loadedFor = '';
	let lastKind = $state<DeviceKind | undefined>(undefined);
	let lastFeatures = $state<Feature[]>([]);
	let lastDeviceName = $state('');
	let lastKeys = $state<KeyInfo[]>([]);

	let deskLoaded = $state(false);
	onMount(() => {
		if (!pipe.loaded) loadDevices();
	});
	// Pass what is connected: an experimental keyboard only joins the desk (and gets a drawing) when connected.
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
	const present = $derived(!!device);
	const kind = $derived(device?.kind ?? caps?.kind ?? lastKind);
	const features = $derived(device?.features ?? caps?.features ?? lastFeatures);
	const isMouse = $derived(kind === 'mouse');
	const word = $derived(isMouse ? 'mouse' : 'keyboard');
	const deviceLabel = $derived(shortName(device?.name ?? caps?.name ?? lastDeviceName) || word);
	const keyInfos = $derived(caps?.keys ?? lastKeys);

	async function dumpLayer(id: string, profile: number, l: Layer, existingToken?: number) {
		const token = existingToken ?? ++loadToken;
		const prevSelected = selectedId;
		const switchingTarget = loadedProfile !== profile || loadedLayer !== l;
		loading = true;
		loadError = null;
		dataFresh = false;
		if (switchingTarget) {
			staged = new Map();
			batchResults = null;
			rows = [];
			normal = [];
			selectedId = null;
			loadedProfile = null;
			loadedLayer = null;
		}
		try {
			const [r, n] = await Promise.all([
				daemon<KeyMapping[]>('keymap.dump', id, { layer: l, profile }),
				l === 'normal' ? Promise.resolve(null) : daemon<KeyMapping[]>('keymap.dump', id, { layer: 'normal', profile })
			]);
			if (token !== loadToken) return;
			rows = r;
			normal = n ?? r;
			loadedProfile = profile;
			loadedLayer = l;
			dataFresh = true;
			hasLoaded = true;
			selectedId = prevSelected !== null && r.some((k) => k.key === prevSelected) ? prevSelected : (r[0]?.key ?? null);
		} catch (e) {
			if (token !== loadToken) return;
			loadError = errorText(e);
		} finally {
			if (token === loadToken) loading = false;
		}
	}

	async function initDevice(id: string) {
		const token = ++loadToken;
		loading = true;
		loadError = null;
		dataFresh = false;
		profilesFresh = false;
		profileNeeded = false;
		caps = null;

		const wantedLayer = lastLayerByDevice.get(id) ?? 'normal';
		layer = wantedLayer;

		try {
			const c = await daemon<Capabilities>('capabilities', id);
			if (token !== loadToken) return;
			caps = c;
			lastKind = c.kind;
			lastFeatures = [...c.features];
			lastDeviceName = c.name;
			lastKeys = c.keys;

			const effectiveLayer: Layer = c.keymap_layers.includes(wantedLayer) ? wantedLayer : (c.keymap_layers[0] ?? 'normal');
			layer = effectiveLayer;
			lastLayerByDevice.set(id, effectiveLayer);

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
					dataFresh = false;
					profileNeeded = true;
					loading = false;
					return;
				} else {
					loadError = `The ${word} did not report any onboard profiles.`;
					loading = false;
					return;
				}
				profilesFresh = true;
			} else {
				profilesFresh = true;
				p = 1;
			}
			selectedProfile = p;
			await dumpLayer(id, p, effectiveLayer, token);
		} catch (e) {
			if (token !== loadToken) return;
			loadError = errorText(e);
			loading = false;
		}
	}

	// Only device presence and id trigger initial load: status polls rebuild the device list every 2s.
	$effect(() => {
		const id = deviceId;
		if (id !== loadedFor) {
			loadedFor = id;
			loadToken++;
			caps = null;
			hasLoaded = false;
			lastKind = undefined;
			lastFeatures = [];
			lastDeviceName = '';
			lastKeys = [];
			profiles = null;
			selectedProfile = null;
			loadedProfile = null;
			loadedLayer = null;
			dataFresh = false;
			profilesFresh = false;
			profileNeeded = false;
			rows = [];
			normal = [];
			selectedId = null;
			staged = new Map();
			batchResults = null;
			loadError = null;
			loading = false;
			busy = false;
			capturing = false;
			heldMods = [];
			captureError = null;
		}
		if (present) {
			const dev = untrack(() => device);
			if (dev) {
				lastKind = dev.kind;
				lastFeatures = [...dev.features];
				lastDeviceName = dev.name;
			}
			untrack(() => initDevice(id));
		} else {
			loadToken++;
			caps = null;
			dataFresh = false;
			profilesFresh = false;
			loading = false;
			busy = false;
			staged = new Map();
			capturing = false;
			heldMods = [];
			captureError = null;
		}
	});

	function switchLayer(next: Layer) {
		if (busy || staged.size > 0 || (next === layer && !loadError)) return;
		layer = next;
		lastLayerByDevice.set(deviceId, next);
		batchResults = null;
		if (selectedProfile !== null) dumpLayer(deviceId, selectedProfile, next);
	}

	function switchProfile(p: number) {
		if (busy || staged.size > 0 || !Number.isFinite(p) || (p === selectedProfile && dataFresh && !loadError)) return;
		selectedProfile = p;
		profileNeeded = false;
		batchResults = null;
		dumpLayer(deviceId, p, layer);
	}

	const selected = $derived(rows.find((k) => k.key === selectedId) ?? null);
	const dataReady = $derived(
		dataFresh && !profileNeeded && selectedProfile !== null && loadedProfile === selectedProfile && loadedLayer === layer && !loadError && !loading
	);
	const normalById = $derived(new Map(normal.map((k) => [k.key, k.function])));
	/** Does this key do something other than its normal job on the layer shown? */
	const changed = (k: KeyMapping) => {
		if (layer === 'normal') {
			if (k.original_function) return k.function !== k.original_function;
			if (k.default_function) return k.function !== k.default_function;
			return SPECIAL_FN.test(k.function);
		}
		return normalById.get(k.key) !== k.function;
	};
	/** Was this key explicitly remapped away from its recorded original (or normal default)? */
	const isUserChanged = (k: KeyMapping) =>
		k.original_function
			? k.function !== k.original_function
			: layer === 'normal' && !!k.default_function && k.function !== k.default_function;
	function resetTargetSpec(k: KeyMapping): string | null {
		if (k.has_original) return k.original_function ?? null;
		if (layer === 'normal' && k.default_function) return k.default_function;
		return null;
	}
	function stagedTargetLabel(edit: StagedKeyEdit): string {
		if (edit.kind === 'set') return actionName(edit.spec, describeFunction(edit.spec, deviceId), deviceId);
		if (edit.target !== null) return actionName(edit.target, describeFunction(edit.target, deviceId), deviceId);
		return edit.key.has_original ? 'Recorded original' : 'Original setting';
	}
	function stagedDisplaySpec(edit: StagedKeyEdit): string | null {
		return edit.kind === 'set' ? edit.spec : edit.target;
	}
	function stagedShortLabel(edit: StagedKeyEdit): string {
		const s = stagedDisplaySpec(edit);
		return s ? shortLabel(s, deviceId) : 'Reset';
	}
	function effectiveSpecOf(k: KeyMapping): string | null {
		const edit = staged.get(k.key);
		return edit ? stagedDisplaySpec(edit) : k.function;
	}
	const assignsLeftClick = (edit: StagedKeyEdit) => stagedDisplaySpec(edit) === 'button 1';

	const canRestore = $derived(
		!!selected &&
			(selected.has_original
				? !selected.original_function || selected.function !== selected.original_function
				: layer === 'normal' && !!selected.default_function && selected.default_function !== selected.function)
	);
	const gelOf = (k: KeyMapping): Gel | null => gelFor(k.function, changed(k), deviceId);
	const action = (k: { function: string; description: string }) => actionName(k.function, k.description, deviceId);
	const layers = $derived(caps?.keymap_layers ?? ['normal', 'hypershift']);

	// Experimental devices: remapping stays off until the read-only keymap check passes.
	const isLocked = $derived(locked(caps, 'keymap'));
	const onchecks = (checks: FeatureCheck[]) => caps && (caps = { ...caps, checks });

	/** Mice traced from their product photo get their own drawing; every other mouse gets the plain one. */
	const art = $derived(mouseArt(deviceId));
	const changes = $derived(rows.filter((k) => gelOf(k)));

	// Keycaps for the drawing, keyed by the layout's shape names (the keymap's LED names).
	const board = $derived(desk.find((d) => d.id === deviceId && d.kind === 'keyboard') ?? null);
	const keyByLed = $derived(new Map(keyInfos.filter((k) => k.led).map((k) => [k.led!, k.id])));
	const ledById = $derived(new Map(keyInfos.filter((k) => k.led).map((k) => [k.id, k.led!])));
	const capMap = $derived.by(() => {
		const m = new Map<string, Cap>();
		const byId = new Map(rows.map((k) => [k.key, k]));
		for (const s of board?.shapes ?? []) {
			if (!s.is_key) continue;
			const id = keyByLed.get(s.name);
			const k = id !== undefined ? byId.get(id) : undefined;
			if (!k) {
				m.set(s.name, { fixed: true });
				continue;
			}
			const edit = staged.get(k.key);
			if (edit) {
				const effSpec = stagedDisplaySpec(edit);
				const gel = (effSpec ? gelFor(effSpec, true, deviceId) : null) ?? 'yours';
				m.set(s.name, {
					sub: stagedShortLabel(edit),
					gel,
					changed: true,
					label: `${friendlyKeyName(s.name)}: ${action(k)}, staged ${stagedTargetLabel(edit)}`
				});
				continue;
			}
			const gel = gelOf(k);
			const userChanged = isUserChanged(k);
			m.set(s.name, {
				sub: gel ? shortLabel(k.function, deviceId) : undefined,
				gel: gel ?? undefined,
				changed: userChanged,
				label: `${friendlyKeyName(s.name)}: ${action(k)}${userChanged ? ' (changed)' : ''}`
			});
		}
		return m;
	});
	// Mouse: every button as a region on the drawing.
	const mouseRegions = $derived(
		new Map(
			rows.map((k) => {
				const edit = staged.get(k.key);
				if (edit) {
					const effSpec = stagedDisplaySpec(edit);
					const gel = (effSpec ? gelFor(effSpec, true, deviceId) : null) ?? 'yours';
					return [
						k.name,
						{
							name: k.name,
							label: `${keyTitle(k.name)}: ${action(k)}, staged ${stagedTargetLabel(edit)}`,
							gel,
							selected: k.key === selectedId
						}
					];
				}
				return [
					k.name,
					{
						name: k.name,
						label: `${keyTitle(k.name)}: ${action(k)}`,
						gel: gelOf(k),
						selected: k.key === selectedId
					}
				];
			})
		)
	);
	const unit = $derived(isMouse ? ['button', 'buttons'] : ['key', 'keys']);

	const keyName = (k: KeyMapping) => {
		const led = ledById.get(k.key);
		return led ? legendFor(led) || 'Space' : keyTitle(k.name);
	};
	const keyHeading = (k: KeyMapping) => {
		const led = ledById.get(k.key);
		return led ? friendlyKeyName(led) : keyTitle(k.name);
	};

	// ---- editor -------------------------------------------------------------------------------------
	const pickerId = $props.id();
	let draft = $state<Mapping>({ type: 'off' });
	const selectedStaged = $derived(selected ? (staged.get(selected.key) ?? null) : null);
	const selectedKeySig = $derived(selected ? `${loadedProfile ?? ''}|${loadedLayer ?? ''}|${selected.key}|${selected.function}` : '');
	$effect(() => {
		if (!selectedKeySig) return;
		untrack(() => {
			if (!selected) return;
			const entry = staged.get(selected.key);
			if (entry?.kind === 'set') {
				draft = parseSpec(entry.spec);
			} else if (entry?.kind === 'reset') {
				draft = parseSpec(entry.target ?? resetTargetSpec(selected) ?? selected.function);
			} else {
				draft = parseSpec(selected.function);
			}
		});
	});
	const draftSpec = $derived(toSpec(draft));
	const dirty = $derived(!!selected && draft.type !== 'other' && draftSpec !== selected.function);
	const canStageDraft = $derived(
		!!selected &&
			draft.type !== 'other' &&
			draftSpec !== selected.function &&
			!(selectedStaged?.kind === 'set' && selectedStaged.spec === draftSpec)
	);

	function applyDraft(next: Mapping) {
		draft = next;
		if (selected && staged.has(selected.key) && next.type !== 'other' && toSpec(next) === selected.function) {
			const nextMap = new Map(staged);
			nextMap.delete(selected.key);
			staged = nextMap;
		}
	}

	function stageDraft() {
		if (!selected || draft.type === 'other' || draftSpec === selected.function || blockedByLeftClickGuard) return;
		const next = new Map(staged);
		next.set(selected.key, { kind: 'set', spec: draftSpec, key: selected });
		staged = next;
	}

	function stageRestore() {
		if (!selected || !canRestore || restoreBlockedByLeftClickGuard) return;
		const target = resetTargetSpec(selected);
		const next = new Map(staged);
		next.set(selected.key, { kind: 'reset', key: selected, target });
		staged = next;
		if (target) draft = parseSpec(target);
	}

	function unstageKey(keyId: number) {
		if (!staged.has(keyId)) return;
		const next = new Map(staged);
		next.delete(keyId);
		staged = next;
		if (selected && selected.key === keyId) draft = parseSpec(selected.function);
	}

	function discardAllStaged() {
		staged = new Map();
		if (selected) draft = parseSpec(selected.function);
	}

	type Option = { spec: string; label: string; group: string; aliases: string[] };
	const BASE_OPTIONS: Option[] = (() => {
		const seen = new Set<string>();
		const out: Option[] = [];
		const add = (spec: string, label: string, group: string, extraAliases: string[] = []) => {
			if (seen.has(spec)) return;
			seen.add(spec);
			const aliases = [...new Set([...searchAliasesFor(spec), ...extraAliases])];
			out.push({ spec, label, group, aliases });
		};
		add('key PRINT_SCREEN', 'Print screen', 'Common');
		add('key MUTE', 'Mute', 'Common');
		add('key VOLUME_UP', 'Volume up', 'Common');
		add('key VOLUME_DOWN', 'Volume down', 'Common');
		add('off', 'Do nothing', 'Common');
		for (const m of MODIFIERS) add(`key +${m.spec}`, m.fullLabel, 'Modifiers', m.aliases);
		for (const b of MOUSE_BUTTONS) add(`button ${b.value}`, b.label, 'Mouse');
		for (const g of KEY_GROUPS) {
			for (const k of g.keys) {
				const spec = `key ${k}`;
				const group = g.label === 'Media' && k === 'POWER' ? 'System' : g.label;
				add(spec, describeFunction(spec), group);
			}
		}
		return out;
	})();
	const options = $derived.by((): Option[] => {
		const specials = specialActionsFor(features, isMouse).map((a) => ({
			spec: a.spec,
			label: a.label,
			group: 'Device actions',
			aliases: a.aliases
		}));
		if (!specials.length) return BASE_OPTIONS;
		const commonEnd = BASE_OPTIONS.findIndex((o) => o.group !== 'Common');
		if (commonEnd < 0) return [...BASE_OPTIONS, ...specials];
		return [...BASE_OPTIONS.slice(0, commonEnd), ...specials, ...BASE_OPTIONS.slice(commonEnd)];
	});
	let query = $state('');
	const filtered = $derived.by(() => {
		const q = query.trim().toLowerCase();
		const list = q
			? options.filter(
					(o) =>
						o.label.toLowerCase().includes(q) ||
						o.spec.toLowerCase().includes(q) ||
						o.aliases.some((a) => a.includes(q))
				)
			: options;
		const groups = new Map<string, Option[]>();
		for (const o of list) groups.set(o.group, [...(groups.get(o.group) ?? []), o]);
		return [...groups];
	});
	const flatOptions = $derived(filtered.flatMap(([, opts]) => opts));
	const flatIndexBySpec = $derived(new Map(flatOptions.map((o, i) => [o.spec, i])));
	let activeIndex = $state(-1);
	let optionEls: (HTMLButtonElement | undefined)[] = [];
	let searchEl: HTMLInputElement | undefined = $state();

	$effect(() => {
		void selectedId;
		const q = query.trim();
		activeIndex = q && flatOptions.length > 0 ? 0 : -1;
	});

	function moveActive(next: number, focusOption = false) {
		const n = flatOptions.length;
		if (!n) {
			activeIndex = -1;
			return;
		}
		const idx = ((next % n) + n) % n;
		activeIndex = idx;
		const el = optionEls[idx];
		el?.scrollIntoView({ block: 'nearest' });
		if (focusOption) el?.focus();
	}

	function onSearchKeydown(e: KeyboardEvent) {
		switch (e.key) {
			case 'ArrowDown':
				e.preventDefault();
				moveActive(activeIndex < 0 ? 0 : activeIndex + 1);
				break;
			case 'ArrowUp':
				e.preventDefault();
				moveActive(activeIndex <= 0 ? flatOptions.length - 1 : activeIndex - 1);
				break;
			case 'Enter':
				if (activeIndex >= 0 && flatOptions[activeIndex]) {
					e.preventDefault();
					choose(flatOptions[activeIndex].spec);
				}
				break;
			case 'Escape':
				if (query) {
					e.preventDefault();
					query = '';
					activeIndex = -1;
				} else if (activeIndex >= 0) {
					e.preventDefault();
					activeIndex = -1;
				}
				break;
		}
	}

	function onOptionKeydown(e: KeyboardEvent, idx: number) {
		switch (e.key) {
			case 'ArrowDown':
				e.preventDefault();
				moveActive(idx + 1, true);
				break;
			case 'ArrowUp':
				e.preventDefault();
				moveActive(idx - 1, true);
				break;
			case 'Home':
				e.preventDefault();
				moveActive(0, true);
				break;
			case 'End':
				e.preventDefault();
				moveActive(flatOptions.length - 1, true);
				break;
			case 'Enter':
				e.preventDefault();
				if (flatOptions[idx]) choose(flatOptions[idx].spec);
				break;
			case 'Escape':
				e.preventDefault();
				activeIndex = -1;
				searchEl?.focus();
				break;
		}
	}

	const draftBase = $derived(
		draft.type === 'key' && draft.key === 'NONE' && draft.mods.length === 1
			? `key +${draft.mods[0]}`
			: draft.type === 'key'
				? `key ${draft.key}`
				: toSpec(draft)
	);
	function choose(spec: string) {
		const m = parseSpec(spec);
		if (m.type === 'key' && m.key === 'NONE') {
			applyDraft(m);
		} else if (m.type === 'key' && draft.type === 'key' && draft.key !== 'NONE') {
			applyDraft({ ...m, mods: draft.mods });
		} else {
			applyDraft(m);
		}
	}
	function toggleMod(spec: string) {
		if (draft.type !== 'key') return;
		applyDraft({ ...draft, mods: draft.mods.includes(spec) ? draft.mods.filter((x) => x !== spec) : [...draft.mods, spec] });
	}

	// ---- opt-in local shortcut capture (no background listening) -----------------------------------
	let capturing = $state(false);
	let heldMods = $state<string[]>([]);
	let captureError = $state<string | null>(null);
	let captureBtnEl = $state<HTMLButtonElement | undefined>(undefined);
	let captureBoxEl = $state<HTMLDivElement | undefined>(undefined);

	function startCapture() {
		if (isLocked || !dataReady || loading || busy || selectedProfile === null || !caps || !present) return;
		captureError = null;
		heldMods = [];
		capturing = true;
		tick().then(() => captureBoxEl?.focus());
	}
	function stopCapture(restoreFocus = false) {
		capturing = false;
		heldMods = [];
		captureError = null;
		if (restoreFocus) tick().then(() => captureBtnEl?.focus());
	}

	const heldModPrompt = $derived(
		heldMods.map((spec) => MODIFIERS.find((m) => m.spec === spec)?.label ?? spec).join(' + ')
	);

	// Auto-disarm capture on device/profile/key/layer/state switch.
	$effect(() => {
		void deviceId;
		void selectedProfile;
		void selectedId;
		void layer;
		void isLocked;
		void loading;
		void busy;
		untrack(() => {
			if (capturing) {
				capturing = false;
				heldMods = [];
				captureError = null;
			}
		});
	});

	// Attach window listeners strictly while armed, and clear immediately on Esc/blur/disarm/unmount.
	$effect(() => {
		if (!capturing) return;
		const onKeyDown = (e: KeyboardEvent) => {
			e.preventDefault();
			e.stopPropagation();
			e.stopImmediatePropagation();
			if (e.repeat) return;
			if (e.code === 'Escape') {
				stopCapture(true);
				return;
			}
			const mod = modifierFromCode(e.code);
			if (mod) {
				if (!heldMods.includes(mod)) heldMods = orderModifiers([...heldMods, mod]);
				captureError = null;
				return;
			}
			const usage = usageFromCode(e.code);
			if (!usage) {
				captureError = 'That key cannot be mapped here. Press another key or Esc to cancel.';
				return;
			}
			const activeMods = new Set<string>();
			for (const m of heldMods) {
				if ((m === 'lctrl' || m === 'rctrl') && e.ctrlKey) activeMods.add(m);
				if ((m === 'lshift' || m === 'rshift') && e.shiftKey) activeMods.add(m);
				if ((m === 'lalt' || m === 'ralt') && e.altKey) activeMods.add(m);
				if ((m === 'lwin' || m === 'rwin') && e.metaKey) activeMods.add(m);
			}
			if (e.ctrlKey && !activeMods.has('lctrl') && !activeMods.has('rctrl')) activeMods.add('lctrl');
			if (e.shiftKey && !activeMods.has('lshift') && !activeMods.has('rshift')) activeMods.add('lshift');
			if (e.altKey && !activeMods.has('lalt') && !activeMods.has('ralt')) activeMods.add('lalt');
			if (e.metaKey && !activeMods.has('lwin') && !activeMods.has('rwin')) activeMods.add('lwin');
			applyDraft({ type: 'key', key: usage, mods: orderModifiers(activeMods) });
			stopCapture(true);
		};
		const onKeyUp = (e: KeyboardEvent) => {
			const mod = modifierFromCode(e.code);
			if (mod && heldMods.includes(mod)) {
				heldMods = heldMods.filter((x) => x !== mod);
			}
		};
		const onBlur = () => stopCapture(false);
		window.addEventListener('keydown', onKeyDown, { capture: true });
		window.addEventListener('keyup', onKeyUp, { capture: true });
		window.addEventListener('blur', onBlur);
		return () => {
			window.removeEventListener('keydown', onKeyDown, { capture: true });
			window.removeEventListener('keyup', onKeyUp, { capture: true });
			window.removeEventListener('blur', onBlur);
		};
	});

	// ---- proactive left-click guard (evaluated over live + staged normal-layer mappings) -----------
	const effectiveLeftClickIds = $derived.by(() => {
		const ids = new Set<number>();
		if (!isMouse || layer !== 'normal') return ids;
		for (const r of rows) {
			if (effectiveSpecOf(r) === 'button 1') ids.add(r.key);
		}
		return ids;
	});
	const otherEffectiveHasLeftClick = $derived(
		!!selected && [...effectiveLeftClickIds].some((id) => id !== selected.key)
	);
	const isLastEffectiveLeftClick = $derived(
		isMouse && layer === 'normal' && !!selected && effectiveLeftClickIds.has(selected.key) && !otherEffectiveHasLeftClick
	);
	const blockedByLeftClickGuard = $derived(isLastEffectiveLeftClick && draftSpec !== 'button 1');
	const restoreBlockedByLeftClickGuard = $derived(
		!!selected && isLastEffectiveLeftClick && resetTargetSpec(selected) !== 'button 1'
	);
	const batchBlockedByLeftClickGuard = $derived(
		isMouse &&
			layer === 'normal' &&
			staged.size > 0 &&
			rows.some((r) => r.function === 'button 1') &&
			effectiveLeftClickIds.size === 0
	);

	let busy = $state(false);
	$effect(() => {
		void deviceId;
		void selectedProfile;
		void selectedId;
		void layer;
		query = '';
	});

	const draftAction = $derived(actionName(draftSpec, describeFunction(draftSpec, deviceId), deviceId));
	const profileStatus = $derived(
		selectedProfile === null
			? ''
			: profiles?.active === selectedProfile
				? ' (active)'
				: profiles?.active != null
					? ` (Profile ${profiles.active} is active)`
					: ''
	);
	const layerPrefix = $derived(layer === 'hypershift' ? (isMouse ? 'Hypershift + ' : 'Fn + ') : '');
	const keyTargetLabel = (k: KeyMapping) => `${layerPrefix}${keyHeading(k)}`;
	const targetLabel = $derived(selected ? keyTargetLabel(selected) : '');

	// Order batch writes so assigning TO 'button 1' always runs before removing 'button 1' from another key.
	const orderedStaged = $derived.by((): StagedKeyEdit[] => {
		const entries = [...staged.values()];
		if (!isMouse || layer !== 'normal') return entries;
		const liveById = new Map(rows.map((r) => [r.key, r]));
		const rank = (e: StagedKeyEdit) => {
			if (assignsLeftClick(e)) return 0;
			const live = liveById.get(e.key.key);
			if (live?.function === 'button 1' && !assignsLeftClick(e)) return 2;
			return 1;
		};
		return entries
			.map((edit, idx) => ({ edit, idx, r: rank(edit) }))
			.sort((a, b) => a.r - b.r || a.idx - b.idx)
			.map((x) => x.edit);
	});

	const stagedItems = $derived<StagedWriteItem[]>(
		orderedStaged.map((edit) => ({
			id: String(edit.key.key),
			label: `Profile ${selectedProfile ?? '?'} · ${keyTargetLabel(edit.key)}`,
			before: action(edit.key),
			after: stagedTargetLabel(edit),
			kind: edit.kind
		}))
	);

	const drawerWarning = $derived(
		`Writes ${stagedItems.length} ${stagedItems.length === 1 ? 'change' : 'changes'} sequentially to Profile ${selectedProfile ?? '?'} in the ${word}'s onboard memory, so they keep working without uncoil. Restore original puts back recorded values.`
	);

	const drawerSnapshotKey = $derived(
		`${deviceId}|p${selectedProfile ?? ''}|${layer}|${orderedStaged.map((e) => `${e.key.key}:${e.kind}:${e.key.function}:${stagedDisplaySpec(e) ?? 'reset'}`).join(',')}`
	);

	async function executeBatch() {
		if (!dataReady || selectedProfile === null || !caps || !present || orderedStaged.length === 0 || batchBlockedByLeftClickGuard) return;
		const id = deviceId;
		const profile = selectedProfile;
		const currentLayer = layer;
		const tokenAtStart = loadToken;
		const queue = orderedStaged.map((edit) => ({ ...edit, key: { ...edit.key } }));
		const remaining = new Map<number, StagedKeyEdit>(staged);
		let currentRows = rows.map((r) => ({ ...r }));
		const outcomes: StagedWriteOutcome[] = [];

		busy = true;
		batchResults = null;
		try {
			for (const edit of queue) {
				if (id !== deviceId || profile !== selectedProfile || currentLayer !== layer || tokenAtStart !== loadToken) return;
				const live = currentRows.find((r) => r.key === edit.key.key) ?? edit.key;
				const label = `Profile ${profile} · ${keyTargetLabel(live)}`;
				const requestedLabel = stagedTargetLabel(edit);
				const removesLeftClick =
					isMouse &&
					currentLayer === 'normal' &&
					live.function === 'button 1' &&
					stagedDisplaySpec(edit) !== 'button 1';

				if (removesLeftClick && !currentRows.some((r) => r.key !== live.key && r.function === 'button 1')) {
					outcomes.push({
						id: String(live.key),
						label,
						status: 'skipped',
						detail: 'Skipped because no other button on the mouse currently maps to Left click.'
					});
					continue;
				}

				const pinnedSpec = edit.kind === 'set' ? edit.spec : edit.target;
				const cmd = pinnedSpec !== null ? 'keymap.set' : 'keymap.reset';
				const args: Record<string, unknown> = { key: `#${live.key}`, layer: currentLayer, profile, write: true };
				if (pinnedSpec !== null) args.function = pinnedSpec;

				try {
					const r = await daemon<WriteResult<KeyMapping>>(cmd, id, args);
					if (id !== deviceId || profile !== selectedProfile || currentLayer !== layer || tokenAtStart !== loadToken) return;
					currentRows = currentRows.map((k) => (k.key === r.after.key ? r.after : k));
					rows = currentRows;
					if (currentLayer === 'normal') normal = currentRows;

					if (r.unchanged) {
						remaining.delete(live.key);
						outcomes.push({
							id: String(live.key),
							label,
							status: 'unchanged',
							detail: `Already set to ${action(r.after)}.`
						});
					} else if (r.verified) {
						remaining.delete(live.key);
						outcomes.push({
							id: String(live.key),
							label,
							status: 'verified',
							detail: `Saved on Profile ${profile}. Reads back: ${action(r.after)}.`
						});
					} else {
						remaining.set(live.key, { ...edit, key: r.after });
						outcomes.push({
							id: String(live.key),
							label,
							status: 'mismatch',
							detail: `Requested ${requestedLabel} on Profile ${profile}, but the ${word} reads back: ${action(r.after)}.`
						});
					}
				} catch (e) {
					if (id !== deviceId || profile !== selectedProfile || currentLayer !== layer || tokenAtStart !== loadToken) return;
					outcomes.push({
						id: String(live.key),
						label,
						status: 'failed',
						detail: errorText(e)
					});
				}
				staged = new Map(remaining);
			}
			if (id !== deviceId || profile !== selectedProfile || currentLayer !== layer || tokenAtStart !== loadToken) return;
			batchResults = outcomes;
			if (selectedId !== null) {
				const updated = currentRows.find((r) => r.key === selectedId);
				const stillStaged = remaining.get(selectedId);
				if (stillStaged?.kind === 'set') {
					draft = parseSpec(stillStaged.spec);
				} else if (stillStaged?.kind === 'reset' && updated) {
					draft = parseSpec(stillStaged.target ?? resetTargetSpec(updated) ?? updated.function);
				} else if (updated) {
					draft = parseSpec(updated.function);
				}
			}
		} finally {
			if (id === deviceId && profile === selectedProfile && currentLayer === layer && tokenAtStart === loadToken) {
				busy = false;
			}
		}
	}

	const layerOptions = $derived([
		{ value: 'normal' as const, label: 'Normal' },
		{ value: 'hypershift' as const, label: isMouse ? 'With Hypershift held' : 'With Fn held' }
	]);
</script>

{#if !pipe.loaded}
	<p class="loading">Connecting to the engine…</p>
{:else if pipe.unreachable || (!device && !hasLoaded)}
	<PipeUnavailable page={isMouse ? 'buttons' : 'keys'} unreachable={pipe.unreachable} />
{:else}
	<Workspace title={pageTitle(isMouse ? 'buttons' : 'keys')} scope="device" badge={experimentalBadge(deviceId)} subtitle="Changes are saved in the {word} itself, so they keep working without uncoil." panelLabel={isMouse ? 'Selected button' : 'Selected key'}>
		{#snippet tools()}
			<div class="tools-col">
				<div class="tool-row">
					{#if profiles && profiles.ids.length > 1}
						<label class="prof">
							<span class="sr-only">Onboard profile</span>
							<select
								class="input"
								value={selectedProfile === null ? '' : String(selectedProfile)}
								disabled={busy || loading || staged.size > 0 || !present || !caps || !profilesFresh}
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
					{:else if profiles && profiles.ids.length === 1}
						<span class="prof-tag">Profile {profiles.ids[0]}{profiles.active === profiles.ids[0] ? ' (active)' : ''}</span>
					{/if}
					{#if layers.length > 1}
						<fieldset class="tool-set" disabled={busy || loading || staged.size > 0 || !present || !caps || !profilesFresh}>
							<div class="layer"><Segmented label="Layer" options={layerOptions} value={layer} onchange={switchLayer} /></div>
						</fieldset>
					{/if}
				</div>
				{#if staged.size > 0 && ((profiles && profiles.ids.length > 1) || layers.length > 1)}
					<p class="switch-hint">Save or discard staged changes before switching profile or layer.</p>
				{/if}
			</div>
		{/snippet}

		<div class="map" aria-busy={loading}>
			{#if loadError}
				<p class="outcome bad" role="alert">{loadError}</p>
				<button type="button" class="btn-quiet" disabled={loading || busy || !present} onclick={() => (caps && profilesFresh && selectedProfile !== null ? dumpLayer(deviceId, selectedProfile, layer) : initDevice(deviceId))}>Retry</button>
			{:else if profileNeeded}
				<p class="note">The {word} didn’t report which profile is active. Pick a profile above to view and edit its {unit[1]}.</p>
			{:else if !isMouse}
				{#if board && (caps || hasLoaded) && selectedProfile !== null}
					<Keyboard device={board} caps={capMap} selected={selectedId !== null ? (ledById.get(selectedId) ?? null) : null} onselect={(led) => keyByLed.has(led) && (selectedId = keyByLed.get(led)!)} />
				{:else if deskLoaded && (caps || hasLoaded) && selectedProfile !== null}
					<div class="keylist-wrap">
						<p class="note">No drawing of this keyboard yet. Pick a key from the list.</p>
						<div class="buttons keylist" role="listbox" aria-label="Keys">
							{#each rows as k (k.key)}
								{@const edit = staged.get(k.key)}
								{@const gel = gelOf(k)}
								<button type="button" role="option" aria-selected={k.key === selectedId} onclick={() => (selectedId = k.key)}>
									<span class="bname">{keyName(k)}</span>
									<span class="bdesc">{edit ? `${action(k)} → ${stagedTargetLabel(edit)}` : action(k)}</span>
									{#if edit}<span class="changed-dot" title="Staged change" aria-hidden="true"></span>{:else if gel}<span class="gel" style:background="var(--color-gel-{gel})" title={GEL_NAMES[gel]}></span>{/if}
								</button>
							{/each}
						</div>
					</div>
				{:else}
					<p class="note">Loading the keyboard…</p>
				{/if}
			{:else if selectedProfile !== null}
				<div class="mouse-stage">
				{#if art}
					<MouseDiagram {art} regions={mouseRegions} onselect={(name) => (selectedId = rows.find((k) => k.name === name)?.key ?? selectedId)} />
				{:else}
					<GenericMouse regions={mouseRegions} onselect={(name) => (selectedId = rows.find((k) => k.name === name)?.key ?? selectedId)} />
				{/if}
				<div class="buttons" role="listbox" aria-label="Mouse buttons">
					{#each rows as k (k.key)}
						{@const edit = staged.get(k.key)}
						{@const gel = gelOf(k)}
						<button type="button" role="option" aria-selected={k.key === selectedId} onclick={() => (selectedId = k.key)}>
							<span class="bname">{keyTitle(k.name)}</span>
							<span class="bdesc">{edit ? `${action(k)} → ${stagedTargetLabel(edit)}` : action(k)}</span>
							{#if edit}<span class="changed-dot" title="Staged change" aria-hidden="true"></span>{:else if gel}<span class="gel" style:background="var(--color-gel-{gel})" title={GEL_NAMES[gel]}></span>{/if}
						</button>
					{/each}
				</div>
				</div>
			{:else}
				<p class="note">Loading the mouse…</p>
			{/if}
		</div>

		<section class="changes" aria-labelledby="changes-title">
			<h2 id="changes-title" class="section-title">
				{layer === 'hypershift' ? (isMouse ? 'What Hypershift changes' : 'What Fn changes') : isMouse ? 'Buttons doing something special' : 'Keys doing something special'}
				<span class="count">{changes.length} {changes.length === 1 ? unit[0] : unit[1]}{board ? (isMac ? ' · Cmd and Fn can’t be changed' : ' · Win and Fn can’t be changed') : ''}</span>
			</h2>
			{#if changes.length}
				<div class="rows">
					{#each changes as k (k.key)}
						{@const gel = gelOf(k)!}
						<button type="button" class="row" aria-pressed={k.key === selectedId} onclick={() => (selectedId = k.key)}>
							<span class="mk">{keyName(k)}</span>
							<span class="what">{action(k)}</span>
							<span class="kind"><span class="gel" style:background="var(--color-gel-{gel})"></span>{GEL_NAMES[gel]}</span>
						</button>
					{/each}
				</div>
			{:else}
				<p class="empty">{isMouse ? 'Every button does its usual job on this layer.' : 'Every key sends its own key on this layer.'}</p>
			{/if}
		</section>

		{#if batchBlockedByLeftClickGuard}
			<p class="guard-note" role="note">These staged changes would leave no button mapped to Left click on the normal layer. Map another button to Left click or remove the removal before saving.</p>
		{/if}

		<WriteReviewDrawer
			deviceName={deviceLabel}
			items={stagedItems}
			warning={drawerWarning}
			snapshotKey={drawerSnapshotKey}
			disabled={isLocked || !dataReady || !caps || !present || batchBlockedByLeftClickGuard}
			{busy}
			results={batchResults}
			onremove={(id) => unstageKey(Number(id))}
			ondiscard={discardAllStaged}
			onconfirm={executeBatch}
			ondismissresults={() => (batchResults = null)}
		/>

		{#snippet panel()}
			{#if profileNeeded}
				<p class="note">Pick a profile above first.</p>
			{:else if selected && selectedProfile !== null}
				{#key `${selectedProfile}-${selected.key}-${layer}`}
					<div class="insp" in:fade={{ duration: ms(140) }}>
						<h2 class="kname">{targetLabel}</h2>
						<p class="now"><span class="label">On device · Profile {selectedProfile}{profileStatus}</span>{action(selected)}</p>
						{#if selectedStaged}
							<div class="staged-box" in:fade={{ duration: ms(140) }}>
								<div class="staged-head">
									<span class="staged-pill"><span class="changed-dot" aria-hidden="true"></span>Staged</span>
									<button type="button" class="btn-quiet unstage-btn" disabled={busy} onclick={() => unstageKey(selected.key)}>Remove</button>
								</div>
								<p class="staged-diff">{action(selected)} → {stagedTargetLabel(selectedStaged)}</p>
							</div>
						{/if}

						<CheckNotice {deviceId} {caps} features={['keymap']} {onchecks} compact />

						<fieldset class="edit" disabled={isLocked || !dataReady || loading || busy || !caps || !present || selectedProfile === null}>
						{#if !capturing}
							<button bind:this={captureBtnEl} type="button" class="btn-quiet capture-btn" onclick={startCapture}>
								<KeyboardIcon size={14} />Press a shortcut
							</button>
						{:else}
							<div bind:this={captureBoxEl} class="capture-box" role="status" aria-live="polite" tabindex="-1">
								<div class="capture-head">
									<span class="capture-prompt">
										{#if heldModPrompt}Holding {heldModPrompt} + … · Esc to cancel{:else}Press any key or shortcut now · Esc to cancel{/if}
									</span>
									<button type="button" class="btn-quiet capture-cancel" onclick={() => stopCapture(true)}>Cancel</button>
								</div>
								<p class="note">Captured locally in this window only — not saved until you confirm below.</p>
								{#if captureError}<p class="capture-err">{captureError}</p>{/if}
							</div>
						{/if}
						<div class="search">
							<Search size={14} />
							<input
								bind:this={searchEl}
								class="input"
								type="search"
								role="combobox"
								aria-autocomplete="list"
								aria-expanded={flatOptions.length > 0}
								aria-controls="{pickerId}-list"
								aria-activedescendant={activeIndex >= 0 && flatOptions[activeIndex] ? `${pickerId}-opt-${activeIndex}` : undefined}
								placeholder="Search keys and actions"
								aria-label="Search keys and actions"
								autocomplete="off"
								bind:value={query}
								onkeydown={onSearchKeydown}
							/>
						</div>
						<div id="{pickerId}-list" class="options" role="listbox" aria-label="Change to">
							{#each filtered as [group, opts] (group)}
								<p class="group">{group}</p>
								{#each opts as o (o.spec)}
									{@const idx = flatIndexBySpec.get(o.spec) ?? -1}
									<button
										id="{pickerId}-opt-{idx}"
										bind:this={optionEls[idx]}
										type="button"
										role="option"
										tabindex={-1}
										class:active={idx === activeIndex}
										aria-selected={o.spec === draftBase}
										onfocus={() => (activeIndex = idx)}
										onmouseenter={() => (activeIndex = idx)}
										onkeydown={(e) => onOptionKeydown(e, idx)}
										onclick={() => choose(o.spec)}
									>
										{o.label}{#if o.spec === selected.function}<span class="cur">current</span>{/if}
									</button>
								{/each}
							{:else}
								<p class="empty">Nothing matches “{query}”.</p>
							{/each}
						</div>

						{#if draft.type === 'key'}
							<div class="mods-wrap">
								<p class="label">Hold together with</p>
								<div class="mods" role="group" aria-label="Hold together with">
									{#each MODIFIERS as m (m.spec)}
										<button
											type="button"
											class="mod"
											title={m.fullLabel}
											aria-label={m.fullLabel}
											aria-pressed={draft.mods.includes(m.spec)}
											onclick={() => toggleMod(m.spec)}
										>{m.label}</button>
									{/each}
								</div>
							</div>
						{:else if draft.type === 'other'}
							<p class="note">This key uses a kind of action uncoil can't edit yet (macro, DPI, profile or a custom firmware action). Pick something above to replace it.</p>
						{/if}
						</fieldset>

						{#if isLastEffectiveLeftClick}
							<p class="guard-note" role="note">This is the only button effectively mapped to Left click on the normal layer. Stage another button as Left click first before changing this one.</p>
						{/if}

						{#if canStageDraft}
							<p class="now" in:fade={{ duration: ms(140) }}><span class="label">Draft</span>{draftAction}</p>
						{/if}

						<div class="actions">
							<button
								type="button"
								class="btn"
								disabled={!canStageDraft || isLocked || !dataReady || !caps || !present || busy || blockedByLeftClickGuard}
								onclick={stageDraft}
							>
								{selectedStaged?.kind === 'set' ? 'Update staged change' : 'Stage change'}
							</button>
							<button
								type="button"
								class="btn-quiet"
								disabled={!canRestore || selectedStaged?.kind === 'reset' || isLocked || !dataReady || !caps || !present || busy || restoreBlockedByLeftClickGuard}
								onclick={stageRestore}
							>
								Stage restore original
							</button>
						</div>
						<p class="note">Stage one or more {unit[1]}, then review and save them together below.</p>
					</div>
				{/key}
			{:else}
				<p class="note">Pick a {unit[0]} to change it.</p>
			{/if}
		{/snippet}
	</Workspace>
{/if}

<style>
	.loading {
		margin: 24px 28px;
		color: var(--color-ink-3);
	}
	.tools-col {
		display: grid;
		justify-items: end;
		gap: 4px;
	}
	.tool-row {
		display: flex;
		align-items: center;
		gap: 10px;
	}
	.switch-hint {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 11.5px;
		text-align: right;
	}
	.tool-set {
		min-width: 0;
		margin: 0;
		padding: 0;
		border: 0;
	}
	.tool-set:disabled {
		opacity: 0.45;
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
	.layer {
		width: 250px;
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
	.mouse-stage {
		display: grid;
		grid-template-columns: minmax(280px, 420px) minmax(0, 1fr);
		gap: 28px;
		align-items: center;
		width: 100%;
	}
	.buttons {
		display: grid;
		gap: 6px;
		width: 100%;
	}
	.buttons button {
		display: grid;
		grid-template-columns: 140px 1fr auto;
		align-items: center;
		gap: 12px;
		height: 40px;
		padding: 0 12px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-surface);
		text-align: left;
	}
	.buttons button:hover {
		border-color: var(--color-seam-2);
	}
	.buttons button:active {
		background: var(--color-surface-2);
		border-color: var(--color-ink-3);
	}
	.buttons button[aria-selected='true'] {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
	}
	.buttons button:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
	}
	.keylist-wrap {
		display: grid;
		gap: 10px;
		width: 100%;
	}
	.keylist {
		grid-template-columns: repeat(auto-fill, minmax(280px, 1fr));
		max-height: 440px;
		overflow-y: auto;
	}
	.bname {
		font-weight: 600;
	}
	.bdesc {
		color: var(--color-ink-3);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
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
	.kname {
		margin: 0;
		font-family: var(--font-display);
		font-size: 22px;
		font-weight: 600;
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
	.capture-btn {
		justify-self: start;
	}
	.capture-box {
		display: grid;
		gap: 8px;
		padding: 10px 12px;
		border: 1.5px solid var(--color-select);
		border-radius: var(--radius);
		background: var(--color-surface);
	}
	.capture-box:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
	}
	.capture-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 10px;
	}
	.capture-prompt {
		color: var(--color-ink);
		font-size: 12.5px;
		font-weight: 600;
		line-height: 1.4;
	}
	.capture-cancel {
		height: 28px;
		padding: 0 10px;
		font-size: 12px;
	}
	.capture-err {
		margin: 0;
		color: var(--color-warn);
		font-size: 12px;
		line-height: 1.4;
	}
	.guard-note {
		margin: 0;
		padding: 8px 10px;
		border: 1px solid var(--color-seam-2);
		border-radius: var(--radius);
		background: var(--color-surface);
		color: var(--color-warn);
		font-size: 12px;
		line-height: 1.45;
	}
	.search {
		position: relative;
		display: grid;
		align-items: center;
		color: var(--color-ink-3);
	}
	.search :global(svg) {
		position: absolute;
		left: 10px;
		pointer-events: none;
	}
	.search input {
		width: 100%;
		padding-left: 30px;
	}
	.options {
		display: grid;
		max-height: 240px;
		overflow: auto;
		padding: 4px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-surface);
	}
	.group {
		margin: 8px 8px 3px;
		color: var(--color-ink-3);
		font-size: 11.5px;
		font-weight: 500;
	}
	.group:first-child {
		margin-top: 4px;
	}
	.options button {
		display: flex;
		align-items: center;
		justify-content: space-between;
		height: 30px;
		padding: 0 8px;
		border: 1px solid transparent;
		border-radius: var(--radius-sm);
		background: none;
		color: var(--color-ink-2);
		text-align: left;
	}
	.options button:hover,
	.options button.active {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.options button.active {
		border-color: var(--color-seam-2);
	}
	.options button:active {
		background: var(--color-surface-3);
		border-color: var(--color-ink-3);
	}
	.options button[aria-selected='true'] {
		background: var(--color-surface-2);
		border-color: var(--color-select);
		color: var(--color-ink);
		font-weight: 600;
	}
	.options button:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: -2px;
	}
	.cur {
		color: var(--color-ink-3);
		font-size: 11px;
		font-weight: 400;
	}
	.mods-wrap {
		display: grid;
		gap: 6px;
	}
	.mods-wrap .label {
		margin: 0;
	}
	.mods {
		display: grid;
		grid-template-columns: repeat(4, 1fr);
		gap: 6px;
	}
	.mod {
		height: 30px;
		padding: 0 4px;
		border: var(--hair-strong);
		border-radius: var(--radius);
		background: none;
		color: var(--color-ink-2);
		font-size: 12px;
		font-weight: 500;
		white-space: nowrap;
		transition:
			background-color var(--t-mid) var(--ease),
			border-color var(--t-mid) var(--ease),
			color var(--t-mid) var(--ease);
	}
	.mod:hover {
		border-color: var(--color-ink-4);
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.mod:active {
		border-color: var(--color-ink-3);
		background: var(--color-surface-3);
	}
	.mod[aria-pressed='true'] {
		border-color: var(--color-ink);
		background: var(--color-ink);
		color: var(--color-ground);
	}
	.mod:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
	}
	.changed-dot {
		display: inline-block;
		width: 8px;
		height: 8px;
		border-radius: 50%;
		background: var(--color-changed);
		flex: none;
	}
	.staged-box {
		display: grid;
		gap: 6px;
		padding: 10px 12px;
		border: var(--hair-strong);
		border-radius: var(--radius);
		background: var(--color-surface);
	}
	.staged-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
	}
	.staged-pill {
		display: inline-flex;
		align-items: center;
		gap: 6px;
		padding: 1px 7px;
		border: var(--hair);
		border-radius: var(--radius-sm);
		background: var(--color-raised);
		color: var(--color-ink);
		font-size: 11px;
		font-weight: 600;
		line-height: 16px;
	}
	.staged-diff {
		margin: 0;
		color: var(--color-ink-2);
		font-size: 12.5px;
		font-weight: 500;
	}
	.unstage-btn {
		height: 26px;
		padding: 0 9px;
		font-size: 12px;
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: 8px;
	}
	@container map (max-width: 600px) {
		.mouse-stage {
			grid-template-columns: minmax(0, 1fr);
			justify-items: center;
		}
		.buttons {
			max-width: 520px;
		}
	}
</style>
