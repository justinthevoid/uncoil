<script lang="ts">
	// DPI, polling rate and the scroll wheel. On `nostore` mice the current DPI is live (sent as you drag,
	// never stored, like pressing the mouse's DPI button); on `varstore` mice it goes through the two-step
	// onboard write. DPI stages, the polling rate and the scroll wheel settings are stored in the mouse, so
	// they go through the two-step onboard write and report what the mouse read back.
	import { onDestroy, onMount, untrack } from 'svelte';
	import { fade } from 'svelte/transition';
	import { ArrowDown, ArrowUp, Plus, X } from '@lucide/svelte';
	import Workspace from '#lib/components/Workspace.svelte';
	import { pageTitle } from '#lib/pages.ts';
	import Slider from '#lib/components/Slider.svelte';
	import Segmented from '#lib/components/Segmented.svelte';
	import Toggle from '#lib/components/Toggle.svelte';
	import WriteReviewDrawer, { type StagedWriteItem, type StagedWriteOutcome } from '#lib/components/WriteReviewDrawer.svelte';
	import CheckNotice from '#lib/components/CheckNotice.svelte';
	import PipeUnavailable from '#lib/components/PipeUnavailable.svelte';
	import { daemon } from '#lib/api.ts';
	import { pipe, loadDevices, errorText, experimentalBadge, shortName } from '#lib/daemon.svelte.ts';
	import { locked } from '#lib/checks.ts';
	import { ms } from '#lib/motion.ts';
	import type { Capabilities, Dpi, Feature, FeatureCheck, PerformanceState, ScrollState, WriteResult } from '#lib/types.ts';

	let { deviceId }: { deviceId: string } = $props();

	onMount(() => {
		if (!pipe.loaded) loadDevices();
	});
	const device = $derived(pipe.devices.find((d) => d.id === deviceId) ?? null);
	const present = $derived(!!device);
	const hasPerf = $derived(!!device && (device.features.includes('dpi') || device.features.includes('poll_rate')));
	const hasScrollFeature = $derived(!!device && device.features.includes('scroll'));

	type ScrollMode = 'tactile' | 'free_spin' | 'precision_tactile';
	interface PreviousStoredSnapshot {
		dpi?: Dpi;
		poll_hz?: number;
		stages?: { active: number; list: Dpi[] };
		scroll?: Partial<ScrollState>;
	}

	let caps = $state<Capabilities | null>(null);
	let perf = $state<PerformanceState | null>(null);
	let scroll = $state<ScrollState | null>(null);
	let sawPrecision = $state(false);
	let loadError = $state<string | null>(null);
	let loadToken = 0;
	let loadedFor = '';
	let lastDeviceName = $state('');
	let lastDpiStorage = $state<'nostore' | 'varstore' | null | undefined>(undefined);
	let lastDpiStep = $state<number | null | undefined>(undefined);
	let lastScrollModes = $state<ScrollMode[] | undefined>(undefined);

	// Drafts, reset from what the mouse reports.
	let dpiX = $state(800);
	let dpiY = $state(800);
	let dpiLinked = $state(true);
	let stages = $state<Dpi[]>([]);
	let active = $state(1);
	let linked = $state(true);
	let poll = $state<number>(1000);

	let liveTimer: ReturnType<typeof setTimeout> | undefined;
	let liveError = $state<string | null>(null);
	let saving = $state(false);
	let batchResults = $state<StagedWriteOutcome[] | null>(null);
	let previousSnapshot = $state<PreviousStoredSnapshot | null>(null);

	const fmt = (d: Dpi) => (d.x === d.y ? `${d.x}` : `${d.x}×${d.y}`);
	const formatStages = (list: Dpi[], act: number) => `${list.map(fmt).join(', ')} DPI (stage ${act})`;
	const deviceLabel = $derived(shortName(device?.name ?? caps?.name ?? lastDeviceName) || 'mouse');

	let lastSentDpi = '';
	let liveRetryNonce = $state(0);
	let hasLoaded = $state(false);

	function adopt(p: PerformanceState, parts: { live?: boolean; stages?: boolean; poll?: boolean } = { live: true, stages: true, poll: true }) {
		perf = p;
		if (parts.live && p.dpi) {
			dpiX = p.dpi.x;
			dpiY = p.dpi.y;
			dpiLinked = p.dpi.x === p.dpi.y;
			lastSentDpi = `${p.dpi.x}x${p.dpi.y}`;
		}
		if (parts.stages && p.stages) {
			stages = p.stages.list.map((s) => ({ ...s }));
			active = p.stages.active;
			linked = p.stages.list.every((s) => s.x === s.y);
		}
		if (parts.poll && p.poll_hz !== null) poll = p.poll_hz;
	}

	async function loadDevice(id: string, wantPerf: boolean, wantScroll: boolean) {
		const token = ++loadToken;
		clearTimeout(liveTimer);
		caps = null;
		loadError = null;
		liveError = null;

		try {
			const [c, p, sc] = await Promise.all([
				daemon<Capabilities>('capabilities', id),
				wantPerf ? daemon<PerformanceState>('performance.get', id) : Promise.resolve(null),
				wantScroll ? daemon<ScrollState>('scroll.get', id) : Promise.resolve(null)
			]);
			if (token !== loadToken) return;
			caps = c;
			lastDeviceName = c.name;
			lastDpiStorage = c.dpi_storage;
			lastDpiStep = c.dpi_step;
			lastScrollModes = c.scroll_modes;
			if (p) adopt(p);
			if (sc) adoptScroll(sc);
			hasLoaded = true;
		} catch (e) {
			if (token !== loadToken) return;
			loadError = errorText(e);
		}
	}

	// Track presence + feature booleans instead of the whole `device` object so 2s status polls never wipe drafts.
	$effect(() => {
		const id = deviceId;
		const p = hasPerf;
		const sc = hasScrollFeature;
		if (id !== loadedFor) {
			loadedFor = id;
			loadToken++;
			clearTimeout(liveTimer);
			hasLoaded = false;
			caps = null;
			perf = null;
			scroll = null;
			sawPrecision = false;
			lastSentDpi = '';
			lastDeviceName = '';
			lastDpiStorage = undefined;
			lastDpiStep = undefined;
			lastScrollModes = undefined;
			loadError = null;
			liveError = null;
			batchResults = null;
			previousSnapshot = null;
			saving = false;
		}
		if (present) {
			const dev = untrack(() => device);
			if (dev) lastDeviceName = dev.name;
			untrack(() => loadDevice(id, p, sc));
		} else {
			loadToken++;
			clearTimeout(liveTimer);
			caps = null;
			saving = false;
		}
	});

	const features = $derived((['dpi', 'poll_rate', 'scroll'] as Feature[]).filter((f) => device?.features.includes(f)));
	const dpiLocked = $derived(locked(caps, 'dpi'));
	const pollLocked = $derived(locked(caps, 'poll_rate'));
	const scrollLocked = $derived(locked(caps, 'scroll'));
	const onchecks = (checks: FeatureCheck[]) => caps && (caps = { ...caps, checks });

	const min = $derived(perf?.dpi_min ?? 100);
	const max = $derived(perf?.dpi_max ?? 30000);
	const dpiStep = $derived(caps?.dpi_step ?? lastDpiStep ?? 50);
	const isStoredDpi = $derived(caps?.dpi_storage === 'varstore');
	const isLiveDpi = $derived(caps?.dpi_storage === 'nostore');
	const displayDpiStorage = $derived(caps?.dpi_storage ?? lastDpiStorage);
	const clamp = (v: number) => Math.min(max, Math.max(min, Math.round(v)));
	const LOG_STEPS = 1000;
	const DPI_PRESETS = [400, 800, 1600, 3200];
	const useLogDpi = $derived(min > 0 && max > min && max / min >= 4);
	const dpiPresets = $derived(DPI_PRESETS.filter((v) => v >= min && v <= max));
	const snapDpi = (v: number) => {
		const step = Math.max(1, dpiStep);
		return clamp(Math.round(v / step) * step);
	};
	const dpiToSlider = (dpi: number) => {
		if (!useLogDpi) return clamp(dpi);
		const norm = Math.log(clamp(dpi) / min) / Math.log(max / min);
		return Math.round(Math.min(1, Math.max(0, norm)) * LOG_STEPS);
	};
	const sliderToDpi = (pos: number) => {
		if (!useLogDpi) return clamp(pos);
		if (pos <= 0) return min;
		if (pos >= LOG_STEPS) return max;
		return snapDpi(min * Math.pow(max / min, pos / LOG_STEPS));
	};
	const formatSliderDpi = (currentDpi: number) => (v: number) =>
		String(useLogDpi ? (v === dpiToSlider(currentDpi) ? currentDpi : sliderToDpi(v)) : v);

	function onDpiSliderKeydown(axis: 'both' | 'x' | 'y', e: KeyboardEvent) {
		if (!useLogDpi || !(e.target instanceof HTMLInputElement) || e.target.type !== 'range') return;
		const step = Math.max(1, dpiStep);
		const current = axis === 'y' ? dpiY : dpiX;
		let next: number | null = null;
		switch (e.key) {
			case 'ArrowRight':
			case 'ArrowUp':
				next = clamp(current + step);
				break;
			case 'ArrowLeft':
			case 'ArrowDown':
				next = clamp(current - step);
				break;
			case 'PageUp':
				next = clamp(current + step * 4);
				break;
			case 'PageDown':
				next = clamp(current - step * 4);
				break;
			case 'Home':
				next = min;
				break;
			case 'End':
				next = max;
				break;
		}
		if (next === null) return;
		e.preventDefault();
		if (axis === 'both') setBothDpi(next);
		else if (axis === 'x') dpiX = next;
		else dpiY = next;
	}

	function setDpiLinked(on: boolean) {
		dpiLinked = on;
		if (on) dpiY = dpiX;
	}
	function setBothDpi(v: number) {
		const c = clamp(v);
		dpiX = c;
		dpiY = c;
	}
	const dpiDirty = $derived(!!perf?.dpi && (dpiX !== perf.dpi.x || dpiY !== perf.dpi.y));

	// ---- live DPI (`nostore`): sent ~120 ms after the last change, no confirm -----------------------------
	onDestroy(() => clearTimeout(liveTimer));
	$effect(() => {
		void liveRetryNonce;
		const x = dpiX;
		const y = dpiY;
		const id = deviceId;
		const live = isLiveDpi;
		const hasCaps = !!caps;
		const isPresent = present;
		const lockedNow = dpiLocked;
		clearTimeout(liveTimer);
		if (!hasCaps || !live || !isPresent || !untrack(() => perf?.dpi) || lockedNow) return;
		const reqKey = `${x}x${y}`;
		if (reqKey === lastSentDpi) return;
		liveTimer = setTimeout(async () => {
			lastSentDpi = reqKey;
			try {
				const p = await daemon<PerformanceState>('performance.set', id, { dpi: { x, y } });
				if (id !== deviceId) return;
				if (perf) perf.dpi = p.dpi;
				liveError = null;
			} catch (e) {
				if (id !== deviceId) return;
				lastSentDpi = '';
				liveError = errorText(e);
			}
		}, 120);
	});

	function typedDpi(axis: 'x' | 'y' | 'both', e: Event) {
		const el = e.currentTarget as HTMLInputElement;
		const trimmed = el.value.trim();
		const current = axis === 'y' ? dpiY : dpiX;
		if (trimmed === '' || el.validity.badInput) {
			el.value = String(current);
			return;
		}
		const v = Number(trimmed);
		if (!Number.isFinite(v)) {
			el.value = String(current);
			return;
		}
		const c = clamp(v);
		if (axis === 'both') {
			dpiX = c;
			dpiY = c;
		} else if (axis === 'x') {
			dpiX = c;
		} else {
			dpiY = c;
		}
		el.value = String(c);
	}

	function discardDpi() {
		if (!perf?.dpi) return;
		dpiX = perf.dpi.x;
		dpiY = perf.dpi.y;
		dpiLinked = perf.dpi.x === perf.dpi.y;
		lastSentDpi = `${perf.dpi.x}x${perf.dpi.y}`;
	}

	// ---- stages -------------------------------------------------------------------------------------------
	const stagesMax = $derived(perf?.stages_max ?? 0);
	const canTryStage = $derived(isLiveDpi && !!perf?.dpi);
	const valid = (v: number) => Number.isFinite(v) && v >= min && v <= max;
	const stagesValid = $derived(stages.length > 0 && stages.every((s) => valid(s.x) && valid(s.y)));
	const stagesDirty = $derived(!!perf?.stages && (active !== perf.stages.active || JSON.stringify(stages) !== JSON.stringify(perf.stages.list)));
	function setStage(i: number, axis: 'x' | 'y' | 'both', raw: string) {
		const trimmed = raw.trim();
		const v = trimmed === '' ? NaN : Math.round(Number(trimmed));
		stages = stages.map((s, j) => (j !== i ? s : axis === 'both' ? { x: v, y: v } : { ...s, [axis]: v }));
	}
	function addStage() {
		const last = stages[stages.length - 1]?.x ?? 800;
		const v = clamp(Number.isFinite(last) ? last * 2 : 800);
		stages = [...stages, { x: v, y: v }];
	}
	function removeStage(i: number) {
		stages = stages.filter((_, j) => j !== i);
		if (active > i + 1 || active > stages.length) active = Math.max(1, active - 1);
	}
	function moveStage(i: number, delta: -1 | 1) {
		const j = i + delta;
		if (j < 0 || j >= stages.length) return;
		const next = [...stages];
		const [item] = next.splice(i, 1);
		next.splice(j, 0, item);
		stages = next;
		if (active === i + 1) active = j + 1;
		else if (active === j + 1) active = i + 1;
	}
	function tryStage(s: Dpi) {
		if (!canTryStage || !valid(s.x) || !valid(s.y)) return;
		lastSentDpi = '';
		liveRetryNonce++;
		dpiX = s.x;
		dpiY = s.y;
		dpiLinked = s.x === s.y;
	}
	// Linking again copies each stage's X value to Y. An event, not an effect: an effect that reads and writes
	// `stages` loops on a cleared field, since NaN !== NaN.
	function setLinked(on: boolean) {
		linked = on;
		if (on) stages = stages.map((s) => ({ x: s.x, y: s.x }));
	}

	function discardStages() {
		if (!perf?.stages) return;
		stages = perf.stages.list.map((s) => ({ ...s }));
		active = perf.stages.active;
		linked = perf.stages.list.every((s) => s.x === s.y);
	}

	// ---- polling rate ---------------------------------------------------------------------------------
	const pollOptions = $derived((perf?.poll_rates ?? []).map((hz) => ({ value: String(hz), label: String(hz) })));
	const pollDirty = $derived(perf?.poll_hz !== null && perf?.poll_hz !== undefined && poll !== perf.poll_hz);
	function discardPoll() {
		if (perf?.poll_hz !== null && perf?.poll_hz !== undefined) poll = perf.poll_hz;
	}

	// ---- scroll wheel ---------------------------------------------------------------------------------
	const SCROLL_LABELS: Record<ScrollMode, string> = {
		tactile: 'Tactile',
		free_spin: 'Free spin',
		precision_tactile: 'Precision tactile'
	};
	const WHEEL_CX = 44;
	const WHEEL_CY = 42;
	const WHEEL_R = 23;
	function wheelNotchPath(count: number): string {
		const pts: string[] = [];
		const inner = WHEEL_R - 2.6;
		for (let i = 0; i < count; i++) {
			const a0 = (i / count) * Math.PI * 2;
			const aMid = ((i + 0.48) / count) * Math.PI * 2;
			const x0 = WHEEL_CX + Math.cos(a0) * WHEEL_R;
			const y0 = WHEEL_CY + Math.sin(a0) * WHEEL_R;
			const x1 = WHEEL_CX + Math.cos(aMid) * inner;
			const y1 = WHEEL_CY + Math.sin(aMid) * inner;
			pts.push(`${i === 0 ? 'M' : 'L'}${x0.toFixed(2)} ${y0.toFixed(2)} L${x1.toFixed(2)} ${y1.toFixed(2)}`);
		}
		return `${pts.join(' ')} Z`;
	}
	const tactileNotchPath = wheelNotchPath(12);
	const precisionNotchPath = wheelNotchPath(20);
	let mode = $state<ScrollMode>('tactile');
	let accel = $state(false);
	let reel = $state(false);
	function adoptScroll(sc: ScrollState) {
		scroll = sc;
		if (sc.mode === 'precision_tactile') sawPrecision = true;
		if (sc.mode !== null) mode = sc.mode;
		if (sc.acceleration !== null) accel = sc.acceleration;
		if (sc.smart_reel !== null) reel = sc.smart_reel;
	}
	function discardScroll() {
		if (!scroll) return;
		if (scroll.mode !== null) mode = scroll.mode;
		if (scroll.acceleration !== null) accel = scroll.acceleration;
		if (scroll.smart_reel !== null) reel = scroll.smart_reel;
	}
	function discardAllStored() {
		if (displayDpiStorage === 'varstore') discardDpi();
		discardPoll();
		discardStages();
		discardScroll();
	}
	const hasScroll = $derived(!!scroll && (scroll.mode !== null || scroll.acceleration !== null || scroll.smart_reel !== null));
	/** Only what changed and the mouse supports. */
	const scrollChanges = $derived.by(() => {
		const out: Partial<ScrollState> = {};
		if (!scroll) return out;
		if (scroll.mode !== null && mode !== scroll.mode) out.mode = mode;
		if (scroll.acceleration !== null && accel !== scroll.acceleration) out.acceleration = accel;
		if (scroll.smart_reel !== null && reel !== scroll.smart_reel) out.smart_reel = reel;
		return out;
	});
	const scrollBefore = $derived.by(() => {
		const out: Partial<ScrollState> = {};
		if (!scroll) return out;
		if (scrollChanges.mode !== undefined) out.mode = scroll.mode;
		if (scrollChanges.acceleration !== undefined) out.acceleration = scroll.acceleration;
		if (scrollChanges.smart_reel !== undefined) out.smart_reel = scroll.smart_reel;
		return out;
	});
	const scrollDirty = $derived(Object.keys(scrollChanges).length > 0);
	const MODES = $derived.by(() => {
		const src = caps?.scroll_modes ?? lastScrollModes;
		const base: ScrollMode[] = src?.length ? [...src] : ['tactile', 'free_spin'];
		if ((scroll?.mode === 'precision_tactile' || sawPrecision) && !base.includes('precision_tactile')) {
			base.push('precision_tactile');
		}
		return base.map((value) => ({ value, label: SCROLL_LABELS[value] }));
	});
	const onOff = (b: boolean) => (b ? 'on' : 'off');
	function scrollModeWords(m: ScrollMode) {
		if (m === 'tactile') return 'tactile';
		if (m === 'precision_tactile') return 'precision tactile';
		return 'free spin';
	}
	function scrollText(sc: Partial<ScrollState>) {
		const parts: string[] = [];
		if (sc.mode !== null && sc.mode !== undefined) parts.push(scrollModeWords(sc.mode));
		if (sc.acceleration !== null && sc.acceleration !== undefined) parts.push(`acceleration ${onOff(sc.acceleration)}`);
		if (sc.smart_reel !== null && sc.smart_reel !== undefined) parts.push(`Smart Reel ${onOff(sc.smart_reel)}`);
		return parts.join(', ') || 'nothing';
	}
	function wheelDescription(m: ScrollMode) {
		if (m === 'precision_tactile') return 'Fine detents · tighter step spacing';
		if (m === 'free_spin') return 'Smooth rim · detent disengaged';
		return 'Notched detents · step-by-step resistance';
	}

	// ---- unified stored write drawer ------------------------------------------------------------------
	const dpiDiff = $derived(perf?.dpi ? `${fmt(perf.dpi)} → ${fmt({ x: dpiX, y: dpiY })} DPI` : undefined);
	const pollDiff = $derived(perf?.poll_hz != null ? `${perf.poll_hz} Hz → ${poll} Hz` : undefined);
	const stagesDiff = $derived(
		perf?.stages
			? `${formatStages(perf.stages.list, perf.stages.active)} → ${stagesValid ? formatStages(stages, active) : 'invalid'}`
			: undefined
	);
	const scrollDiff = $derived(scroll && scrollDirty ? `${scrollText(scrollBefore)} → ${scrollText(scrollChanges)}` : undefined);

	const stagedItems = $derived.by((): StagedWriteItem[] => {
		const out: StagedWriteItem[] = [];
		if (stagesDirty && perf?.stages) {
			out.push({
				id: 'stages',
				label: 'DPI stages',
				before: formatStages(perf.stages.list, perf.stages.active),
				after: stagesValid ? formatStages(stages, active) : 'Invalid range'
			});
		}
		// Never put live `nostore` DPI in the onboard drawer; keep `varstore` visible while dimmed on disconnect.
		if (displayDpiStorage === 'varstore' && dpiDirty && perf?.dpi) {
			out.push({
				id: 'dpi',
				label: 'Current DPI',
				before: `${fmt(perf.dpi)} DPI`,
				after: `${fmt({ x: dpiX, y: dpiY })} DPI`
			});
		}
		if (pollDirty && perf?.poll_hz != null) {
			out.push({
				id: 'poll',
				label: 'Polling rate',
				before: `${perf.poll_hz} Hz`,
				after: `${poll} Hz`
			});
		}
		if (scrollDirty && scroll) {
			out.push({
				id: 'scroll',
				label: 'Scroll wheel',
				before: scrollText(scrollBefore),
				after: scrollText(scrollChanges)
			});
		}
		return out;
	});

	const drawerDisabled = $derived(
		!present ||
			!caps ||
			saving ||
			(stagesDirty && !stagesValid) ||
			(isStoredDpi && dpiDirty && dpiLocked) ||
			(pollDirty && pollLocked) ||
			(stagesDirty && dpiLocked) ||
			(scrollDirty && scrollLocked)
	);
	const drawerWarning = $derived(
		`Writes ${stagedItems.length} ${stagedItems.length === 1 ? 'setting' : 'settings'} sequentially to the mouse's onboard memory, so they keep working without uncoil. Use Restore previous afterwards or change them back to undo.`
	);
	const drawerSnapshotKey = $derived(
		`${deviceId}|${stagedItems.map((it) => `${it.id}:${it.before}->${it.after}`).join('|')}`
	);

	function removeStagedItem(id: string) {
		if (id === 'stages') discardStages();
		else if (id === 'dpi') discardDpi();
		else if (id === 'poll') discardPoll();
		else if (id === 'scroll') discardScroll();
	}

	async function saveAllStored() {
		if (!present || !caps || saving || stagedItems.length === 0) return;
		const id = deviceId;
		const tokenAtStart = loadToken;
		const willWriteStages = stagesDirty && !!perf?.stages && stagesValid && !dpiLocked;
		const willWriteDpi = isStoredDpi && dpiDirty && !!perf?.dpi && !dpiLocked;
		const willWritePoll = pollDirty && perf?.poll_hz != null && !pollLocked;
		const willWriteScroll = scrollDirty && !!scroll && !scrollLocked;

		const requestedStages = willWriteStages ? { active, list: $state.snapshot(stages) as Dpi[] } : null;
		const requestedDpi: Dpi | null = willWriteDpi ? { x: dpiX, y: dpiY } : null;
		const requestedPoll = willWritePoll ? poll : null;
		const requestedScroll = willWriteScroll ? ($state.snapshot(scrollChanges) as Partial<ScrollState>) : null;

		const outcomes: StagedWriteOutcome[] = [];
		const savedPrev: PreviousStoredSnapshot = {};
		let batchInitialDpi: Dpi | null = null;

		saving = true;
		batchResults = null;
		try {
			if (requestedStages) {
				try {
					const r = await daemon<WriteResult<PerformanceState>>('performance.set', id, { stages: requestedStages, write: true });
					if (id !== deviceId || tokenAtStart !== loadToken) return;
					if (r.before.dpi) batchInitialDpi = { ...r.before.dpi };
					const st = r.after.stages;
					const back = st ? formatStages(st.list, st.active) : 'no stages';
					if (r.unchanged) {
						adopt(r.after, { stages: true, live: !willWriteDpi });
						outcomes.push({ id: 'stages', label: 'DPI stages', status: 'unchanged', detail: `Already set to ${back}.` });
					} else {
						const prevStages = r.before.stages
							? { active: r.before.stages.active, list: r.before.stages.list.map((s) => ({ ...s })) }
							: null;
						if (prevStages) {
							savedPrev.stages = prevStages;
							previousSnapshot = { ...savedPrev };
						}
						if (r.verified) {
							adopt(r.after, { stages: true, live: !willWriteDpi });
							outcomes.push({ id: 'stages', label: 'DPI stages', status: 'verified', detail: `Saved. Reads back ${back}.` });
						} else {
							if (perf) perf = { ...perf, stages: r.after.stages, ...(!willWriteDpi ? { dpi: r.after.dpi } : {}) };
							const wasNote = prevStages ? ` (was ${formatStages(prevStages.list, prevStages.active)})` : '';
							outcomes.push({
								id: 'stages',
								label: 'DPI stages',
								status: 'mismatch',
								detail: `Requested ${formatStages(requestedStages.list, requestedStages.active)}, but reads back ${back}${wasNote}.`
							});
						}
					}
				} catch (e) {
					if (id !== deviceId || tokenAtStart !== loadToken) return;
					outcomes.push({ id: 'stages', label: 'DPI stages', status: 'failed', detail: errorText(e) });
				}
			}

			if (requestedDpi) {
				try {
					const r = await daemon<WriteResult<PerformanceState>>('performance.set', id, { dpi: requestedDpi, write: true });
					if (id !== deviceId || tokenAtStart !== loadToken) return;
					const back = r.after.dpi ? `${fmt(r.after.dpi)} DPI` : 'no DPI reading';
					if (r.unchanged) {
						if (batchInitialDpi && (batchInitialDpi.x !== requestedDpi.x || batchInitialDpi.y !== requestedDpi.y)) {
							savedPrev.dpi = batchInitialDpi;
							previousSnapshot = { ...savedPrev };
						}
						adopt(r.after, { live: true });
						outcomes.push({ id: 'dpi', label: 'Current DPI', status: 'unchanged', detail: `Already set to ${back}.` });
					} else {
						const prevDpi = batchInitialDpi ?? (r.before.dpi ? { ...r.before.dpi } : null);
						if (prevDpi) {
							savedPrev.dpi = prevDpi;
							previousSnapshot = { ...savedPrev };
						}
						if (r.verified) {
							adopt(r.after, { live: true });
							outcomes.push({ id: 'dpi', label: 'Current DPI', status: 'verified', detail: `Saved. Reads back ${back}.` });
						} else {
							if (perf) perf = { ...perf, dpi: r.after.dpi };
							const wasNote = prevDpi ? ` (was ${fmt(prevDpi)} DPI)` : '';
							outcomes.push({
								id: 'dpi',
								label: 'Current DPI',
								status: 'mismatch',
								detail: `Requested ${fmt(requestedDpi)} DPI, but reads back ${back}${wasNote}.`
							});
						}
					}
				} catch (e) {
					if (id !== deviceId || tokenAtStart !== loadToken) return;
					outcomes.push({ id: 'dpi', label: 'Current DPI', status: 'failed', detail: errorText(e) });
				}
			}

			if (requestedPoll !== null) {
				try {
					const r = await daemon<WriteResult<PerformanceState>>('performance.set', id, { poll_hz: requestedPoll, write: true });
					if (id !== deviceId || tokenAtStart !== loadToken) return;
					const back = `${r.after.poll_hz ?? 'nothing'} Hz`;
					if (r.unchanged) {
						adopt(r.after, { poll: true });
						outcomes.push({ id: 'poll', label: 'Polling rate', status: 'unchanged', detail: `Already set to ${back}.` });
					} else {
						const prevPoll = r.before.poll_hz;
						if (prevPoll !== null) {
							savedPrev.poll_hz = prevPoll;
							previousSnapshot = { ...savedPrev };
						}
						if (r.verified) {
							adopt(r.after, { poll: true });
							outcomes.push({ id: 'poll', label: 'Polling rate', status: 'verified', detail: `Saved. Reads back ${back}.` });
						} else {
							if (perf) perf = { ...perf, poll_hz: r.after.poll_hz };
							const wasNote = prevPoll !== null ? ` (was ${prevPoll} Hz)` : '';
							outcomes.push({
								id: 'poll',
								label: 'Polling rate',
								status: 'mismatch',
								detail: `Requested ${requestedPoll} Hz, but reads back ${back}${wasNote}.`
							});
						}
					}
				} catch (e) {
					if (id !== deviceId || tokenAtStart !== loadToken) return;
					outcomes.push({ id: 'poll', label: 'Polling rate', status: 'failed', detail: errorText(e) });
				}
			}

			if (requestedScroll) {
				try {
					const r = await daemon<WriteResult<ScrollState>>('scroll.set', id, { ...requestedScroll, write: true });
					if (id !== deviceId || tokenAtStart !== loadToken) return;
					if (r.unchanged) {
						adoptScroll(r.after);
						outcomes.push({ id: 'scroll', label: 'Scroll wheel', status: 'unchanged', detail: `Already set to ${scrollText(r.after)}.` });
					} else {
						const prevScroll: Partial<ScrollState> = {};
						if (requestedScroll.mode !== undefined && r.before.mode !== null) prevScroll.mode = r.before.mode;
						if (requestedScroll.acceleration !== undefined && r.before.acceleration !== null) prevScroll.acceleration = r.before.acceleration;
						if (requestedScroll.smart_reel !== undefined && r.before.smart_reel !== null) prevScroll.smart_reel = r.before.smart_reel;
						const hasPrevScroll = Object.keys(prevScroll).length > 0;
						if (hasPrevScroll) {
							savedPrev.scroll = prevScroll;
							previousSnapshot = { ...savedPrev };
						}
						if (r.verified) {
							adoptScroll(r.after);
							outcomes.push({ id: 'scroll', label: 'Scroll wheel', status: 'verified', detail: `Saved. Reads back ${scrollText(r.after)}.` });
						} else {
							scroll = r.after;
							const wasNote = hasPrevScroll ? ` (was ${scrollText(prevScroll)})` : '';
							outcomes.push({
								id: 'scroll',
								label: 'Scroll wheel',
								status: 'mismatch',
								detail: `Requested ${scrollText(requestedScroll)}, but reads back ${scrollText(r.after)}${wasNote}.`
							});
						}
					}
				} catch (e) {
					if (id !== deviceId || tokenAtStart !== loadToken) return;
					outcomes.push({ id: 'scroll', label: 'Scroll wheel', status: 'failed', detail: errorText(e) });
				}
			}

			if (id !== deviceId || tokenAtStart !== loadToken) return;
			batchResults = outcomes;
		} finally {
			if (id === deviceId && tokenAtStart === loadToken) saving = false;
		}
	}

	const canRestorePrevious = $derived.by(() => {
		if (!previousSnapshot || !present || !caps || saving) return false;
		const p = previousSnapshot;
		if (p.dpi && isStoredDpi && !dpiLocked && (dpiX !== p.dpi.x || dpiY !== p.dpi.y)) return true;
		if (p.poll_hz !== undefined && perf?.poll_hz != null && !pollLocked && poll !== p.poll_hz) return true;
		if (p.stages && perf?.stages && !dpiLocked && (active !== p.stages.active || JSON.stringify(stages) !== JSON.stringify(p.stages.list))) return true;
		if (p.scroll && scroll && !scrollLocked) {
			if (p.scroll.mode !== undefined && p.scroll.mode !== null && mode !== p.scroll.mode) return true;
			if (p.scroll.acceleration !== undefined && p.scroll.acceleration !== null && accel !== p.scroll.acceleration) return true;
			if (p.scroll.smart_reel !== undefined && p.scroll.smart_reel !== null && reel !== p.scroll.smart_reel) return true;
		}
		return false;
	});

	function restorePreviousDrafts() {
		if (!previousSnapshot || !caps || !present || saving) return;
		const p = previousSnapshot;
		if (p.dpi && isStoredDpi && !dpiLocked) {
			dpiX = p.dpi.x;
			dpiY = p.dpi.y;
			dpiLinked = p.dpi.x === p.dpi.y;
		}
		if (p.poll_hz !== undefined && perf?.poll_hz != null && !pollLocked) {
			poll = p.poll_hz;
		}
		if (p.stages && perf?.stages && !dpiLocked) {
			stages = p.stages.list.map((s) => ({ ...s }));
			active = p.stages.active;
			linked = p.stages.list.every((s) => s.x === s.y);
		}
		if (p.scroll && scroll && !scrollLocked) {
			if (p.scroll.mode !== undefined && p.scroll.mode !== null) mode = p.scroll.mode;
			if (p.scroll.acceleration !== undefined && p.scroll.acceleration !== null) accel = p.scroll.acceleration;
			if (p.scroll.smart_reel !== undefined && p.scroll.smart_reel !== null) reel = p.scroll.smart_reel;
		}
	}

	const hasLiveDpi = $derived(!!perf?.dpi && displayDpiStorage === 'nostore');
	const hasStoredControls = $derived((!!perf?.dpi && displayDpiStorage === 'varstore') || (!!perf?.stages && stagesMax > 0) || pollOptions.length > 0 || hasScroll);
	const isMixedScope = $derived(hasLiveDpi && hasStoredControls);
	const pageScope = $derived<'session' | 'device' | undefined>(!perf && !scroll ? undefined : isMixedScope ? undefined : hasLiveDpi ? 'session' : displayDpiStorage === 'varstore' || hasStoredControls ? 'device' : undefined);
</script>

{#if !pipe.loaded}
	<p class="loading">Connecting to the engine…</p>
{:else if pipe.unreachable || (!device && !hasLoaded)}
	<PipeUnavailable page="performance" unreachable={pipe.unreachable} />
{:else}
	<Workspace
		title={pageTitle('performance')}
		scope={pageScope}
		badge={experimentalBadge(deviceId)}
		subtitle={perf
			? displayDpiStorage === 'varstore'
				? `DPI, DPI stages${hasScroll ? ', the polling rate and the scroll wheel settings are' : ' and the polling rate are'} saved in the mouse, so they keep working without uncoil.`
				: `The current DPI changes right away and isn't stored. DPI stages${hasScroll ? ', the polling rate and the scroll wheel settings are' : ' and the polling rate are'} saved in the mouse, so they keep working without uncoil.`
			: 'The scroll wheel settings are saved in the mouse, so they keep working without uncoil.'}
	>
		{#if loadError}
			<p class="outcome bad" role="alert">{loadError}</p>
		{:else if perf || scroll}
			<CheckNotice {deviceId} {caps} {features} {onchecks} />
			<div class="grid">
				{#if perf?.dpi}
					<section class="card live" aria-labelledby="live-title">
						{#if isMixedScope}
							<div class="card-head">
								<h2 id="live-title" class="section-title">Current DPI</h2>
								<span class="scope-tag">{displayDpiStorage === 'varstore' ? 'Saved on the device · Works without uncoil' : 'Temporary · Ends when disconnected'}</span>
							</div>
						{:else}
							<h2 id="live-title" class="section-title">Current DPI</h2>
						{/if}
						<fieldset disabled={dpiLocked || saving || !caps || !present}>
							<Toggle label="Same DPI for X and Y" bind:checked={() => dpiLinked, setDpiLinked} />
							{#if dpiLinked}
								<div class="dpi-row">
									<!-- svelte-ignore a11y_no_static_element_interactions -->
									<div class="slider" onkeydown={(e) => onDpiSliderKeydown('both', e)}>
										<Slider
											label="DPI"
											bind:value={() => dpiToSlider(dpiX), (v) => setBothDpi(sliderToDpi(v))}
											min={useLogDpi ? 0 : min}
											max={useLogDpi ? LOG_STEPS : max}
											step={useLogDpi ? 1 : dpiStep}
											format={formatSliderDpi(dpiX)}
											ends={['Slower pointer', 'Faster pointer']}
											disabled={dpiLocked || saving || !caps || !present}
										/>
									</div>
									<input class="input num" type="number" aria-label="DPI" {min} {max} step={dpiStep} value={dpiX} onchange={(e) => typedDpi('both', e)} onblur={(e) => typedDpi('both', e)} />
								</div>
							{:else}
								<div class="dpi-row">
									<!-- svelte-ignore a11y_no_static_element_interactions -->
									<div class="slider" onkeydown={(e) => onDpiSliderKeydown('x', e)}>
										<Slider
											label="DPI X"
											bind:value={() => dpiToSlider(dpiX), (v) => (dpiX = sliderToDpi(v))}
											min={useLogDpi ? 0 : min}
											max={useLogDpi ? LOG_STEPS : max}
											step={useLogDpi ? 1 : dpiStep}
											format={formatSliderDpi(dpiX)}
											ends={['Slower', 'Faster']}
											disabled={dpiLocked || saving || !caps || !present}
										/>
									</div>
									<input class="input num" type="number" aria-label="DPI X" {min} {max} step={dpiStep} value={dpiX} onchange={(e) => typedDpi('x', e)} onblur={(e) => typedDpi('x', e)} />
								</div>
								<div class="dpi-row">
									<!-- svelte-ignore a11y_no_static_element_interactions -->
									<div class="slider" onkeydown={(e) => onDpiSliderKeydown('y', e)}>
										<Slider
											label="DPI Y"
											bind:value={() => dpiToSlider(dpiY), (v) => (dpiY = sliderToDpi(v))}
											min={useLogDpi ? 0 : min}
											max={useLogDpi ? LOG_STEPS : max}
											step={useLogDpi ? 1 : dpiStep}
											format={formatSliderDpi(dpiY)}
											ends={['Slower', 'Faster']}
											disabled={dpiLocked || saving || !caps || !present}
										/>
									</div>
									<input class="input num" type="number" aria-label="DPI Y" {min} {max} step={dpiStep} value={dpiY} onchange={(e) => typedDpi('y', e)} onblur={(e) => typedDpi('y', e)} />
								</div>
							{/if}
							{#if dpiPresets.length}
								<div class="presets" role="group" aria-label="Quick DPI presets">
									{#each dpiPresets as preset (preset)}
										<button
											type="button"
											class="preset-chip num"
											aria-pressed={dpiX === preset && dpiY === preset}
											onclick={() => setBothDpi(preset)}
										>{preset}</button>
									{/each}
								</div>
							{/if}
						</fieldset>
						{#if displayDpiStorage === 'varstore'}
							<p class="hint">Saved in this mouse's own memory. Review and save your staged changes below.</p>
							{#if dpiDirty && dpiDiff}
								<div class="diff-row" in:fade={{ duration: ms(140) }}>
									<div class="diff-info">
										<span class="changed-dot" aria-hidden="true"></span>
										<span>{dpiDiff}</span>
									</div>
									<button type="button" class="btn-quiet diff-discard" disabled={saving} onclick={discardDpi}>Discard</button>
								</div>
							{/if}
						{:else}
							<p class="hint">Changes as you drag. It isn't saved: pressing the mouse's DPI button or reconnecting it goes back to a stage.</p>
							{#if liveError}<p class="outcome bad" role="alert">{liveError}</p>{/if}
						{/if}
					</section>
				{/if}

				{#if pollOptions.length}
					<section class="card poll" aria-labelledby="poll-title">
						{#if isMixedScope}
							<div class="card-head">
								<h2 id="poll-title" class="section-title">Polling rate</h2>
								<span class="scope-tag">Saved on the device · Works without uncoil</span>
							</div>
						{:else}
							<h2 id="poll-title" class="section-title">Polling rate</h2>
						{/if}
						<p class="hint">How many times a second (Hz) the mouse reports its position to the PC. Higher is smoother but uses more CPU{device && device.connection !== 'wired' ? ' and battery' : ''}.</p>
						<fieldset disabled={pollLocked || saving || !caps || !present}>
							<Segmented label="Polling rate" options={pollOptions} value={String(poll)} onchange={(v) => (poll = Number(v))} />
						</fieldset>
						{#if pollDirty && pollDiff}
							<div class="diff-row" in:fade={{ duration: ms(140) }}>
								<div class="diff-info">
									<span class="changed-dot" aria-hidden="true"></span>
									<span>{pollDiff}</span>
								</div>
								<button type="button" class="btn-quiet diff-discard" disabled={saving} onclick={discardPoll}>Discard</button>
							</div>
						{/if}
					</section>
				{/if}

				{#if perf?.stages && stagesMax > 0}
					<section class="card stages" aria-labelledby="stages-title">
						{#if isMixedScope}
							<div class="card-head">
								<h2 id="stages-title" class="section-title">DPI stages</h2>
								<span class="scope-tag">Saved on the device · Works without uncoil</span>
							</div>
						{:else}
							<h2 id="stages-title" class="section-title">DPI stages</h2>
						{/if}
						<p class="hint">The mouse's DPI button steps through these. The chosen stage is the one it starts on.</p>
						<fieldset disabled={dpiLocked || saving || !caps || !present}>
							<Toggle label="Same DPI for X and Y" bind:checked={() => linked, setLinked} />
							<div class="rows" role="radiogroup" aria-label="Active stage">
								<div class="row head" class:split={!linked} aria-hidden="true">
									<span></span><span>{linked ? 'DPI' : 'X'}</span>{#if !linked}<span>Y</span>{/if}<span></span>
								</div>
								{#each stages as s, i (i)}
									<div class="row" class:split={!linked}>
										<button type="button" class="stage" role="radio" aria-checked={active === i + 1} onclick={() => (active = i + 1)}>
											<span class="dot" aria-hidden="true"></span>Stage {i + 1}
										</button>
										{#if linked}
											<input class="input num" class:bad={!valid(s.x)} type="number" aria-label="Stage {i + 1} DPI" {min} {max} step={dpiStep} value={Number.isFinite(s.x) ? s.x : ''} oninput={(e) => setStage(i, 'both', e.currentTarget.value)} />
										{:else}
											<input class="input num" class:bad={!valid(s.x)} type="number" aria-label="Stage {i + 1} DPI X" {min} {max} step={dpiStep} value={Number.isFinite(s.x) ? s.x : ''} oninput={(e) => setStage(i, 'x', e.currentTarget.value)} />
											<input class="input num" class:bad={!valid(s.y)} type="number" aria-label="Stage {i + 1} DPI Y" {min} {max} step={dpiStep} value={Number.isFinite(s.y) ? s.y : ''} oninput={(e) => setStage(i, 'y', e.currentTarget.value)} />
										{/if}
										<div class="stage-actions">
											{#if canTryStage}
												<button
													type="button"
													class="try-btn"
													aria-label={valid(s.x) && valid(s.y) ? `Try stage ${i + 1} (${fmt(s)} DPI)` : `Try stage ${i + 1}`}
													title="Try this stage live without saving"
													disabled={dpiLocked || saving || !valid(s.x) || !valid(s.y)}
													onclick={() => tryStage(s)}
												>Try</button>
											{/if}
											<button type="button" class="stage-ib" aria-label="Move stage {i + 1} up" title="Move stage up" disabled={i === 0} onclick={() => moveStage(i, -1)}><ArrowUp size={14} /></button>
											<button type="button" class="stage-ib" aria-label="Move stage {i + 1} down" title="Move stage down" disabled={i === stages.length - 1} onclick={() => moveStage(i, 1)}><ArrowDown size={14} /></button>
											<button type="button" class="remove" aria-label="Remove stage {i + 1}" title="Remove stage" disabled={stages.length <= 1} onclick={() => removeStage(i)}><X size={15} /></button>
										</div>
									</div>
								{/each}
							</div>
							<div class="stage-tools">
								<button type="button" class="btn-quiet" disabled={stages.length >= stagesMax} onclick={addStage}><Plus size={15} />Add stage</button>
								<span class="hint">{stages.length} of {stagesMax}{stagesValid ? '' : ` · each between ${min} and ${max}`}</span>
							</div>
						</fieldset>
						{#if stagesDirty && stagesDiff}
							<div class="diff-row" in:fade={{ duration: ms(140) }}>
								<div class="diff-info">
									<span class="changed-dot" aria-hidden="true"></span>
									<span>{stagesDiff}</span>
								</div>
								<button type="button" class="btn-quiet diff-discard" disabled={saving} onclick={discardStages}>Discard</button>
							</div>
						{/if}
					</section>
				{/if}

				{#if scroll && hasScroll}
					<section class="card scroll" aria-labelledby="scroll-title">
						{#if isMixedScope}
							<div class="card-head">
								<h2 id="scroll-title" class="section-title">Scroll wheel</h2>
								<span class="scope-tag">Saved on the device · Works without uncoil</span>
							</div>
						{:else}
							<h2 id="scroll-title" class="section-title">Scroll wheel</h2>
						{/if}
						{#if scroll.mode !== null}
							<div class="wheel-card">
								<svg class="wheel-svg" viewBox="0 0 120 72" width="120" height="72" aria-hidden="true">
									<!-- Mouse top housing slot cutaway -->
									<path d="M8 52 C24 38, 96 38, 112 52" fill="none" stroke="var(--color-seam-2)" stroke-width="1.25" />
									<rect x="12" y="52" width="96" height="12" rx="4" fill="var(--color-raised)" stroke="var(--color-seam)" stroke-width="1" />
									<!-- Wheel rim -->
									{#if mode === 'tactile'}
										<path d={tactileNotchPath} fill="var(--color-surface-2)" stroke="var(--color-ink-2)" stroke-width="1.25" stroke-linejoin="round" />
									{:else if mode === 'precision_tactile'}
										<path d={precisionNotchPath} fill="var(--color-surface-2)" stroke="var(--color-ink-2)" stroke-width="1.15" stroke-linejoin="round" />
									{:else}
										<circle cx={WHEEL_CX} cy={WHEEL_CY} r={WHEEL_R} fill="var(--color-surface-2)" stroke="var(--color-ink-2)" stroke-width="1.35" />
										<path d="M21 25 A28 28 0 0 1 67 25" fill="none" stroke="var(--color-ink-3)" stroke-width="1.25" stroke-dasharray="3 2.5" stroke-linecap="round" />
									{/if}
									<!-- Wheel axle hub -->
									<circle cx={WHEEL_CX} cy={WHEEL_CY} r="7" fill="var(--color-surface)" stroke="var(--color-seam-2)" stroke-width="1" />
									<circle cx={WHEEL_CX} cy={WHEEL_CY} r="2.2" fill="var(--color-ink-3)" />
									<!-- Detent pawl arm (engaged for tactile modes, retracted for free spin) -->
									{#if mode === 'free_spin'}
										<line x1="78" y1="30" x2="102" y2="30" stroke="var(--color-ink-4)" stroke-width="2" stroke-linecap="round" />
										<circle cx="102" cy="30" r="2.5" fill="var(--color-ink-4)" />
										<text x="76" y="21" class="wheel-axis">Open</text>
									{:else}
										<line x1="65" y1="38" x2="102" y2="32" stroke="var(--color-ink)" stroke-width="2" stroke-linecap="round" />
										<circle cx="65" cy="38" r="2.2" fill="var(--color-ink)" />
										<circle cx="102" cy="32" r="2.5" fill="var(--color-ink-2)" />
										<text x="76" y="21" class="wheel-axis">Engaged</text>
									{/if}
								</svg>
								<div class="wheel-copy">
									<div class="wheel-head">
										<span class="wheel-name">{SCROLL_LABELS[mode]}</span>
										<span class="wheel-tag">{scroll.mode !== mode ? 'Preview' : 'On device'}</span>
									</div>
									<p class="wheel-desc">{wheelDescription(mode)}</p>
								</div>
							</div>
						{/if}
						<fieldset disabled={scrollLocked || saving || !caps || !present}>
							{#if scroll.mode !== null}
								<Segmented label="Scroll mode" options={MODES} value={mode} onchange={(v) => (mode = v)} />
								<p class="hint">Tactile scrolls in steps you can feel. Free spin lets the wheel spin on by itself. The mouse's scroll mode button switches it too.</p>
							{/if}
							{#if scroll.acceleration !== null}
								<Toggle label="Acceleration" bind:checked={accel} hint="Scrolls further the faster you turn the wheel." />
							{/if}
							{#if scroll.smart_reel !== null}
								<Toggle label="Smart Reel" bind:checked={reel} hint="Switches to free spin by itself when you flick the wheel fast, and back to tactile when it slows down." />
							{/if}
						</fieldset>
						{#if scrollDirty && scrollDiff}
							<div class="diff-row" in:fade={{ duration: ms(140) }}>
								<div class="diff-info">
									<span class="changed-dot" aria-hidden="true"></span>
									<span>{scrollDiff}</span>
								</div>
								<button type="button" class="btn-quiet diff-discard" disabled={saving} onclick={discardScroll}>Discard</button>
							</div>
						{/if}
					</section>
				{/if}
			</div>

			{#if hasStoredControls}
				<div class="drawer-wrap">
					{#if canRestorePrevious}
						<div class="prev-bar" in:fade={{ duration: ms(140) }}>
							<span class="hint">Previous stored settings from before your last save are available. This fills the drafts for review without saving.</span>
							<button type="button" class="btn-quiet diff-discard" onclick={restorePreviousDrafts}>Restore previous</button>
						</div>
					{/if}
					<WriteReviewDrawer
						deviceName={deviceLabel}
						items={stagedItems}
						warning={drawerWarning}
						snapshotKey={drawerSnapshotKey}
						disabled={drawerDisabled}
						busy={saving}
						results={batchResults}
						onremove={removeStagedItem}
						ondiscard={discardAllStored}
						onconfirm={saveAllStored}
						ondismissresults={() => (batchResults = null)}
					/>
				</div>
			{/if}
		{:else}
			<p class="loading-inline">Reading the mouse…</p>
		{/if}
	</Workspace>
{/if}

<style>
	.loading {
		margin: 24px 28px;
		color: var(--color-ink-3);
	}
	.loading-inline {
		margin: 0;
		color: var(--color-ink-3);
	}
	.grid {
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(0, 1.15fr);
		grid-template-areas: 'live stages' 'poll stages' 'scroll stages';
		grid-template-rows: auto auto 1fr;
		gap: 16px;
		align-items: start;
		max-width: 1040px;
	}
	.live {
		grid-area: live;
	}
	.poll {
		grid-area: poll;
	}
	.stages {
		grid-area: stages;
	}
	.scroll {
		grid-area: scroll;
	}
	.card {
		display: grid;
		gap: 12px;
		padding: 18px;
		border: var(--hair);
		border-radius: var(--radius-lg);
		background: var(--color-surface);
		min-width: 0;
	}
	.card-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 6px 10px;
	}
	.scope-tag {
		display: inline-flex;
		align-items: center;
		padding: 1px 7px;
		border: var(--hair);
		border-radius: var(--radius-sm);
		background: var(--color-raised);
		color: var(--color-ink-3);
		font-size: 11px;
		font-weight: 500;
		line-height: 16px;
		white-space: nowrap;
	}
	fieldset {
		display: grid;
		gap: 12px;
		min-width: 0;
		margin: 0;
		padding: 0;
		border: 0;
		transition: opacity var(--t-mid) var(--ease);
	}
	fieldset:disabled {
		opacity: 0.45;
	}
	.hint {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.5;
	}
	.dpi-row {
		display: grid;
		grid-template-columns: minmax(0, 1fr) 92px;
		gap: 14px;
		align-items: center;
	}
	.dpi-row :global(.slider.disabled) {
		opacity: 1;
	}
	.input {
		width: 100%;
		min-width: 0;
		text-align: right;
	}
	.input.bad {
		border-color: var(--color-warn);
	}
	.presets {
		display: flex;
		flex-wrap: wrap;
		gap: 6px;
	}
	.preset-chip {
		height: 28px;
		padding: 0 11px;
		border: 1px solid var(--color-seam-2);
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--color-ink-2);
		font-size: 12px;
		font-weight: 500;
		transition:
			background-color var(--t-fast) var(--ease),
			border-color var(--t-fast) var(--ease),
			color var(--t-fast) var(--ease);
	}
	.preset-chip:hover:not(:disabled) {
		background: var(--color-surface-2);
		border-color: var(--color-ink-4);
		color: var(--color-ink);
	}
	.preset-chip[aria-pressed='true'] {
		border-color: var(--color-ink);
		background: var(--color-ink);
		color: var(--color-ground);
	}
	.preset-chip:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 2px;
	}
	.rows {
		display: grid;
		gap: 6px;
	}
	.row {
		display: grid;
		grid-template-columns: minmax(90px, 1fr) minmax(0, 96px) auto;
		gap: 8px;
		align-items: center;
	}
	.row.split {
		grid-template-columns: minmax(90px, 1fr) minmax(0, 82px) minmax(0, 82px) auto;
	}
	.row.head {
		color: var(--color-ink-3);
		font-size: 12px;
		font-weight: 500;
	}
	.row.head span:nth-child(n + 2) {
		text-align: right;
		padding-right: 10px;
	}
	.stage {
		display: flex;
		align-items: center;
		gap: 10px;
		height: 34px;
		padding: 0 10px;
		border: 0;
		border-radius: var(--radius);
		background: none;
		color: var(--color-ink-2);
		text-align: left;
		transition: background-color var(--t-mid) var(--ease);
	}
	.stage:hover:not(:disabled) {
		color: var(--color-ink);
	}
	.stage[aria-checked='true'] {
		background: var(--color-surface-2);
		color: var(--color-ink);
		font-weight: 600;
	}
	.dot {
		width: 14px;
		height: 14px;
		flex: none;
		border-radius: 50%;
		border: 1.5px solid var(--color-ink-4);
	}
	.stage[aria-checked='true'] .dot {
		border: 4.5px solid var(--color-select);
	}
	.stage-actions {
		display: flex;
		align-items: center;
		justify-content: flex-end;
		gap: 2px;
	}
	.try-btn {
		height: 28px;
		padding: 0 9px;
		margin-right: 4px;
		border: 1px solid var(--color-seam-2);
		border-radius: var(--radius-sm);
		background: transparent;
		color: var(--color-ink-2);
		font-size: 12px;
		font-weight: 500;
		transition:
			background-color var(--t-fast) var(--ease),
			border-color var(--t-fast) var(--ease),
			color var(--t-fast) var(--ease);
	}
	.try-btn:hover:not(:disabled) {
		background: var(--color-surface-2);
		border-color: var(--color-ink-4);
		color: var(--color-ink);
	}
	.try-btn:disabled {
		opacity: 0.35;
	}
	.try-btn:focus-visible,
	.stage-ib:focus-visible,
	.remove:focus-visible {
		outline: 2px solid var(--color-select);
		outline-offset: 1px;
	}
	.stage-ib,
	.remove {
		display: grid;
		place-items: center;
		width: 28px;
		height: 28px;
		border: 0;
		border-radius: var(--radius-sm);
		background: none;
		color: var(--color-ink-3);
	}
	.stage-ib:hover:not(:disabled),
	.remove:hover:not(:disabled) {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.stage-ib:disabled,
	.remove:disabled {
		opacity: 0.3;
	}
	.stage-tools {
		display: flex;
		align-items: center;
		gap: 12px;
	}
	.poll :global(.seg button) {
		padding: 0 4px;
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
	.wheel-card {
		display: grid;
		grid-template-columns: 120px minmax(0, 1fr);
		align-items: center;
		gap: 12px;
		padding: 10px 12px;
		border: var(--hair);
		border-radius: var(--radius);
		background: var(--color-raised);
	}
	.wheel-svg {
		display: block;
		flex: none;
	}
	.wheel-axis {
		fill: var(--color-ink-3);
		font-family: var(--font-sans);
		font-size: 9px;
	}
	.wheel-copy {
		display: grid;
		gap: 4px;
		min-width: 0;
	}
	.wheel-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 6px 8px;
	}
	.wheel-name {
		color: var(--color-ink);
		font-size: 13px;
		font-weight: 600;
	}
	.wheel-tag {
		padding: 1px 6px;
		border: var(--hair);
		border-radius: var(--radius-sm);
		background: var(--color-surface);
		color: var(--color-ink-3);
		font-size: 11px;
		font-weight: 500;
		white-space: nowrap;
	}
	.wheel-desc {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.4;
	}
	.drawer-wrap {
		display: grid;
		gap: 10px;
		max-width: 1040px;
	}
	.prev-bar {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 8px 12px;
		padding: 10px 14px;
		border: var(--hair);
		border-radius: var(--radius-lg);
		background: var(--color-raised);
	}
	@container view (max-width: 820px) {
		.grid {
			grid-template-columns: minmax(0, 1fr);
			grid-template-areas: 'live' 'poll' 'stages' 'scroll';
			grid-template-rows: auto;
		}
	}
</style>
