<script lang="ts">
	// Settings for one effect (top-level or a Studio layer). Edits the effect in place via whole-property
	// assignments so proxy-backed zone materialization and undo checkpoints stay clean.
	import { Plus, Trash2 } from '@lucide/svelte';
	import Dial from './Dial.svelte';
	import Slider from './Slider.svelte';
	import Toggle from './Toggle.svelte';
	import GelPicker from './GelPicker.svelte';
	import Segmented from './Segmented.svelte';
	import { toHex } from '#lib/effects.ts';
	import type { LayerEffect, Rgb } from '#lib/types.ts';

	interface Props {
		effect: LayerEffect;
		defaultWheelCenter?: [number, number];
	}
	let { effect: fx, defaultWheelCenter = [8.1, 3.1] }: Props = $props();
	const isMac = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);

	// Speed on a log scale: reads evenly from a slow drift (60 s per cycle) to a quick cycle (2 s).
	const SLOW = 60;
	const FAST = 2;
	const toPos = (period: number) => (100 * Math.log(period / SLOW)) / Math.log(FAST / SLOW);
	const toPeriod = (pos: number) => Math.round(SLOW * Math.pow(FAST / SLOW, pos / 100) * 10) / 10;
	const fmtPeriod = (p: number) => `${p < 10 ? p.toFixed(1) : Math.round(p)} s`;
	const pct = (v: number) => `${Math.round(v)}%`;
	const secs = (v: number) => `${v.toFixed(1)} s`;
	const round1 = (v: number) => Math.round(v * 10) / 10;

	// ---- multi-colour lists (1–8 colours) for breathing and starlight --------------------------------
	const MAX_COLORS = 8;
	const DEFAULT_PALETTE: Rgb[] = [
		[224, 163, 62],
		[77, 127, 184],
		[224, 85, 154],
		[42, 157, 143],
		[154, 124, 224],
		[243, 211, 107],
		[215, 38, 46],
		[106, 168, 79]
	];
	let selectedSlot = $state(0);
	let lastBreathColors: Rgb[] = [[224, 163, 62]];
	let lastStarColors: Rgb[] = [[255, 244, 192]];

	const cloneColors = (list: Rgb[]): Rgb[] => list.map(([r, g, b]) => [r, g, b]);
	const colorEq = (a: Rgb, b: Rgb) => a[0] === b[0] && a[1] === b[1] && a[2] === b[2];
	const nextPaletteColor = (existing: Rgb[]): Rgb => {
		const unused = DEFAULT_PALETTE.find((cand) => !existing.some((cur) => colorEq(cur, cand)));
		return [...(unused ?? DEFAULT_PALETTE[existing.length % DEFAULT_PALETTE.length])] as Rgb;
	};

	const activeSlot = $derived(
		fx.kind === 'breathing' || fx.kind === 'starlight' ? Math.min(selectedSlot, Math.max(0, fx.colors.length - 1)) : 0
	);

	function setMultiMode(kind: 'breathing' | 'starlight', mode: 'auto' | 'custom') {
		if (fx.kind !== kind) return;
		if (mode === 'auto') {
			if (fx.colors.length > 0) {
				if (kind === 'breathing') lastBreathColors = cloneColors(fx.colors);
				else lastStarColors = cloneColors(fx.colors);
			}
			fx.colors = [];
			selectedSlot = 0;
			return;
		}
		if (fx.colors.length > 0) return;
		const fallback = kind === 'breathing' ? lastBreathColors : lastStarColors;
		fx.colors = cloneColors(fallback.length ? fallback : [[224, 163, 62]]);
		selectedSlot = 0;
	}

	function setColorAt(index: number, color: Rgb) {
		if (fx.kind !== 'breathing' && fx.kind !== 'starlight') return;
		fx.colors = fx.colors.map((cur, i) => (i === index ? ([color[0], color[1], color[2]] as Rgb) : ([cur[0], cur[1], cur[2]] as Rgb)));
	}

	function addColor() {
		if ((fx.kind !== 'breathing' && fx.kind !== 'starlight') || fx.colors.length >= MAX_COLORS) return;
		const added = nextPaletteColor(fx.colors);
		const next = [...cloneColors(fx.colors), added];
		fx.colors = next;
		selectedSlot = next.length - 1;
	}

	function removeColorAt(index: number) {
		if ((fx.kind !== 'breathing' && fx.kind !== 'starlight') || fx.colors.length <= 1) return;
		const next = cloneColors(fx.colors.filter((_, i) => i !== index));
		fx.colors = next;
		selectedSlot = Math.min(index, next.length - 1);
	}

	// ---- wheel.center --------------------------------------------------------------------------------
	let lastWheelCenter: [number, number] | null = null;
	let lastSyncedCenter = '';
	let wheelXDraft = $state('');
	let wheelYDraft = $state('');

	$effect(() => {
		if (fx.kind !== 'wheel') {
			lastSyncedCenter = '';
			return;
		}
		const c = fx.center;
		const key = c ? `${c[0]},${c[1]}` : 'null';
		if (key === lastSyncedCenter) return;
		lastSyncedCenter = key;
		if (c) {
			lastWheelCenter = [c[0], c[1]];
			wheelXDraft = String(round1(c[0]));
			wheelYDraft = String(round1(c[1]));
		}
	});

	function setWheelCenterMode(mode: 'auto' | 'custom') {
		if (fx.kind !== 'wheel') return;
		if (mode === 'auto') {
			if (fx.center) lastWheelCenter = [fx.center[0], fx.center[1]];
			lastSyncedCenter = 'null';
			fx.center = null;
			return;
		}
		if (fx.center) return;
		const seed: [number, number] = lastWheelCenter
			? [round1(lastWheelCenter[0]), round1(lastWheelCenter[1])]
			: [round1(defaultWheelCenter[0]), round1(defaultWheelCenter[1])];
		lastSyncedCenter = `${seed[0]},${seed[1]}`;
		wheelXDraft = String(seed[0]);
		wheelYDraft = String(seed[1]);
		fx.center = seed;
	}

	function onWheelCoordInput(axis: 0 | 1, raw: string) {
		if (axis === 0) wheelXDraft = raw;
		else wheelYDraft = raw;
		if (fx.kind !== 'wheel' || !fx.center) return;
		const trimmed = raw.trim();
		if (!trimmed) return;
		const parsed = Number(trimmed);
		if (!Number.isFinite(parsed)) return;
		const next: [number, number] = axis === 0 ? [parsed, fx.center[1]] : [fx.center[0], parsed];
		lastWheelCenter = next;
		lastSyncedCenter = `${next[0]},${next[1]}`;
		fx.center = next;
	}
</script>

<div class="settings">
	{#if fx.kind === 'wave'}
		{@const e = fx}
		<Dial label="Direction" bind:value={e.angle_deg} reverse={e.reverse} />
		<Slider label="Speed" min={0} max={100} step={0.5} bind:value={() => toPos(e.period_s), (v) => (e.period_s = toPeriod(v))} format={(v) => `${fmtPeriod(toPeriod(v))} per cycle`} ends={['Slower', 'Faster']} />
		<Slider label="Band width" min={6} max={60} bind:value={e.wavelength} format={(v) => `${v} keys`} ends={['Tight', 'Broad']} />
		<Toggle label="Reverse direction" bind:checked={e.reverse} />
	{:else if fx.kind === 'spectrum'}
		{@const e = fx}
		<Slider label="Speed" min={0} max={100} step={0.5} bind:value={() => toPos(e.period_s), (v) => (e.period_s = toPeriod(v))} format={(v) => `${fmtPeriod(toPeriod(v))} per cycle`} ends={['Slower', 'Faster']} />
	{:else if fx.kind === 'static'}
		{@const e = fx}
		<GelPicker label="Colour" value={e.color} onchange={(c) => c && (e.color = c)} />
	{:else if fx.kind === 'breathing' || fx.kind === 'starlight'}
		{@const e = fx}
		{@const isBreath = e.kind === 'breathing'}
		{@const mode = e.colors.length > 0 ? 'custom' : 'auto'}
		<Segmented
			label="Colours"
			options={[
				{ value: 'auto' as const, label: isBreath ? 'Rainbow' : 'Random' },
				{ value: 'custom' as const, label: 'Custom colours' }
			]}
			value={mode}
			onchange={(m) => setMultiMode(e.kind, m)}
		/>
		{#if e.colors.length > 0}
			<div class="multi-colors">
				<div class="slot-head">
					<span class="label">Palette ({e.colors.length} of {MAX_COLORS})</span>
					<div class="slot-actions">
						{#if e.colors.length > 1}
							<button
								type="button"
								class="slot-btn"
								aria-label="Remove colour {activeSlot + 1}"
								onclick={() => removeColorAt(activeSlot)}
							>
								<Trash2 size={12} />Remove
							</button>
						{/if}
						{#if e.colors.length < MAX_COLORS}
							<button type="button" class="slot-btn" onclick={addColor}>
								<Plus size={12} />Add colour
							</button>
						{/if}
					</div>
				</div>
				<div class="slots" role="group" aria-label="Custom colour slots">
					{#each e.colors as c, i (i)}
						<button
							type="button"
							class="slot-chip"
							aria-pressed={i === activeSlot}
							aria-label="Colour {i + 1}: {toHex(c).toUpperCase()}"
							onclick={() => (selectedSlot = i)}
						>
							<span class="slot-swatch" style:background={toHex(c)}></span>
							<span class="num">{i + 1}</span>
						</button>
					{/each}
				</div>
				<GelPicker
					label={e.colors.length === 1 ? 'Colour' : `Colour ${activeSlot + 1}`}
					value={e.colors[activeSlot]}
					onchange={(c) => c && setColorAt(activeSlot, c)}
				/>
			</div>
		{/if}
		{#if e.kind === 'breathing'}
			<Slider label="Speed" min={0} max={100} step={0.5} bind:value={() => toPos(e.period_s), (v) => (e.period_s = toPeriod(v))} format={(v) => `${fmtPeriod(toPeriod(v))} per breath`} ends={['Slower', 'Faster']} />
		{:else}
			<Slider label="How many" min={2} max={60} bind:value={() => Math.round(e.density * 100), (v) => (e.density = v / 100)} format={pct} ends={['Sparse', 'Busy']} />
			<Slider label="Twinkle length" min={0.3} max={5} step={0.1} bind:value={e.twinkle_s} format={secs} ends={['Quick', 'Slow']} />
		{/if}
	{:else if fx.kind === 'fire'}
		{@const e = fx}
		<Slider label="Flame height" min={10} max={100} bind:value={() => Math.round(e.height * 100), (v) => (e.height = v / 100)} format={pct} ends={['Low', 'Tall']} />
		<Slider label="Speed" min={25} max={300} bind:value={() => Math.round(e.speed * 100), (v) => (e.speed = v / 100)} format={(v) => `${(v / 100).toFixed(2)}×`} ends={['Calm', 'Wild']} />
	{:else if fx.kind === 'wheel'}
		{@const e = fx}
		<Slider label="Speed" min={0} max={100} step={0.5} bind:value={() => toPos(e.period_s), (v) => (e.period_s = toPeriod(v))} format={(v) => `${fmtPeriod(toPeriod(v))} per turn`} ends={['Slower', 'Faster']} />
		<Toggle label="Turn the other way" bind:checked={e.reverse} />
		<div class="center-section">
			<span class="label">Center</span>
			<Segmented
				label="Wheel center"
				options={[
					{ value: 'auto' as const, label: 'Keyboard center (auto)' },
					{ value: 'custom' as const, label: 'Custom' }
				]}
				value={e.center ? 'custom' : 'auto'}
				onchange={setWheelCenterMode}
			/>
			{#if e.center}
				<div class="coords">
					<label class="coord-field">
						<span class="label">X</span>
						<input
							class="input num"
							type="number"
							step="0.1"
							value={wheelXDraft}
							oninput={(ev) => onWheelCoordInput(0, ev.currentTarget.value)}
						/>
					</label>
					<label class="coord-field">
						<span class="label">Y</span>
						<input
							class="input num"
							type="number"
							step="0.1"
							value={wheelYDraft}
							oninput={(ev) => onWheelCoordInput(1, ev.currentTarget.value)}
						/>
					</label>
				</div>
				<div>
					<button type="button" class="btn-quiet reset-center" onclick={() => setWheelCenterMode('auto')}>Reset to keyboard center</button>
				</div>
			{/if}
			<p class="note">Desk coordinates in key units. You can also drag the crosshair directly on the desk preview.</p>
		</div>
	{:else if fx.kind === 'reactive'}
		{@const e = fx}
		<GelPicker label="Colour" rainbow value={e.color} onchange={(c) => (e.color = c)} />
		<Slider label="Fade" min={0.2} max={4} step={0.1} bind:value={e.fade_s} format={secs} ends={['Quick', 'Slow']} />
		<p class="note">Lights the keys you press. While this effect is on, the engine listens for key presses and keeps only where on the keyboard each one was, never what you typed.</p>
		{#if isMac}
			<p class="note">On macOS, allow <b>Input Monitoring</b> for <code>uncoild</code> in System Settings → Privacy &amp; Security, then restart the engine.</p>
		{/if}
	{:else if fx.kind === 'ripple'}
		{@const e = fx}
		<GelPicker label="Colour" rainbow value={e.color} onchange={(c) => (e.color = c)} />
		<Slider label="Speed" min={4} max={40} bind:value={e.speed} format={(v) => `${Math.round(v)} keys/s`} ends={['Slow', 'Fast']} />
		<Slider label="Ring width" min={0.5} max={6} step={0.5} bind:value={e.width} format={(v) => `${v} keys`} ends={['Thin', 'Wide']} />
		<Slider label="Fade" min={0.3} max={4} step={0.1} bind:value={e.fade_s} format={secs} ends={['Quick', 'Slow']} />
		<p class="note">Spreads from the keys you press. While this effect is on, the engine listens for key presses and keeps only where on the keyboard each one was, never what you typed.</p>
		{#if isMac}
			<p class="note">On macOS, allow <b>Input Monitoring</b> for <code>uncoild</code> in System Settings → Privacy &amp; Security, then restart the engine.</p>
		{/if}
	{:else if fx.kind === 'audio_meter'}
		{@const e = fx}
		<Segmented
			label="Direction"
			options={[
				{ value: 'left' as const, label: 'Left to right' },
				{ value: 'center' as const, label: 'From center' }
			]}
			value={e.origin ?? 'left'}
			onchange={(v) => (e.origin = v)}
		/>
		<Segmented
			label="Colour"
			options={[
				{ value: 'meter' as const, label: 'VU meter' },
				{ value: 'single' as const, label: 'One colour' },
				{ value: 'rainbow' as const, label: 'Rainbow' }
			]}
			value={e.palette ?? 'meter'}
			onchange={(p) => {
				e.palette = p;
				if (p === 'single' && !e.color) e.color = [224, 163, 62];
			}}
		/>
		{#if (e.palette ?? 'meter') === 'single'}
			<GelPicker label="Colour" value={e.color ?? [224, 163, 62]} onchange={(c) => c && (e.color = c)} />
		{/if}
		<Segmented
			label="Background"
			options={[
				{ value: 'transparent' as const, label: 'Transparent' },
				{ value: 'off' as const, label: 'Off' },
				{ value: 'color' as const, label: 'Colour' }
			]}
			value={e.background ?? 'transparent'}
			onchange={(bg) => {
				e.background = bg;
				if (bg === 'color' && !e.background_color) e.background_color = [38, 198, 218];
			}}
		/>
		{#if (e.background ?? 'transparent') === 'color'}
			<GelPicker label="Background colour" value={e.background_color ?? [38, 198, 218]} onchange={(c) => c && (e.background_color = c)} />
		{/if}
		<Slider label="Sensitivity" min={25} max={400} bind:value={() => Math.round(e.sensitivity * 100), (v) => (e.sensitivity = v / 100)} format={(v) => `${(v / 100).toFixed(2)}×`} ends={['Less', 'More']} />
		<p class="note">Follows the volume level of whatever your computer is playing. uncoil measures only the peak volume level and never records, stores, or sends any audio.</p>
		{#if isMac}
			<p class="note">On macOS 14.2+, allow <b>Screen &amp; System Audio Recording</b> (under <b>System Audio Recording Only</b> in System Settings → Privacy &amp; Security → Screen &amp; System Audio Recording) for <code>uncoild</code>, then restart the engine. uncoil never captures your screen and discards every audio sample immediately after measuring its level.</p>
		{/if}
	{:else}
		<p class="note">Lights stay dark.</p>
	{/if}
</div>

<style>
	.settings {
		display: grid;
		gap: 18px;
	}
	.multi-colors {
		display: grid;
		gap: 10px;
	}
	.slot-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 6px;
	}
	.slot-actions {
		display: inline-flex;
		align-items: center;
		gap: 4px;
	}
	.slot-btn {
		display: inline-flex;
		align-items: center;
		gap: 4px;
		height: 26px;
		padding: 0 8px;
		border: var(--hair-strong);
		border-radius: var(--radius-sm);
		background: var(--color-surface);
		color: var(--color-ink-2);
		font-size: 11.5px;
		font-weight: 500;
		transition:
			background-color var(--t-fast) var(--ease),
			color var(--t-fast) var(--ease);
	}
	.slot-btn:hover {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.slots {
		display: flex;
		flex-wrap: wrap;
		gap: 5px;
	}
	.slot-chip {
		display: inline-flex;
		align-items: center;
		gap: 5px;
		height: 28px;
		padding: 0 8px 0 5px;
		border: var(--hair-strong);
		border-radius: var(--radius-sm);
		background: var(--color-surface);
		color: var(--color-ink-2);
		font-size: 11.5px;
		font-weight: 500;
		transition:
			background-color var(--t-fast) var(--ease),
			border-color var(--t-fast) var(--ease),
			color var(--t-fast) var(--ease);
	}
	.slot-chip:hover {
		background: var(--color-surface-2);
		color: var(--color-ink);
	}
	.slot-chip[aria-pressed='true'] {
		border-color: var(--color-select);
		box-shadow: inset 0 0 0 1px var(--color-select);
		color: var(--color-ink);
		font-weight: 600;
	}
	.slot-swatch {
		width: 12px;
		height: 16px;
		border-radius: 2px;
		box-shadow: inset 0 0 0 1px rgb(0 0 0 / 0.14);
	}
	.center-section {
		display: grid;
		gap: 10px;
	}
	.coords {
		display: grid;
		grid-template-columns: repeat(2, minmax(0, 1fr));
		gap: 8px;
	}
	.coord-field {
		display: grid;
		gap: 4px;
		min-width: 0;
	}
	.reset-center {
		height: 28px;
		padding: 0 10px;
		font-size: 12px;
	}
	.note {
		margin: 0;
		color: var(--color-ink-3);
		font-size: 12px;
		line-height: 1.5;
	}
	.note b {
		color: var(--color-ink-2);
		font-weight: 600;
	}
	.note code {
		font-size: 11.5px;
		color: var(--color-ink-2);
	}
</style>
