<script lang="ts">
	// An effect card's swatch: the effect itself, rendered on a small 15 × 5 keyboard laid over a keyboard's
	// real extent by the same effect code as the desk preview (lib/effect.ts). Shows a deterministic,
	// unmistakable still by default and animates only when `active` is true, unpaused, visible, and motion
	// is allowed.
	import { onMount } from 'svelte';
	import { frameWith, type Inputs } from '#lib/effect.ts';
	import { onReducedMotionChange, reducedMotion } from '#lib/motion.ts';
	import { onTick, STILL } from '#lib/ticker.ts';
	import type { LayerEffect, PreviewPress, Rgb } from '#lib/types.ts';

	interface Props {
		effect: LayerEffect;
		/** Animate when true (for example on the selected or hovered card); shows a deterministic still when false. */
		active?: boolean;
		/** Hold the swatch on its deterministic still even while active. */
		paused?: boolean;
	}
	let { effect: fx, active = false, paused = false }: Props = $props();

	const COLS = 15;
	const ROWS = 5;
	const KB = { w: 16.25, h: 6.25 };
	const cell = (c: number, r: number): [number, number] => [((c + 0.5) / COLS) * KB.w, ((r + 0.5) / ROWS) * KB.h];
	const baseInputs: Inputs = {
		bounds: { minX: 0, minY: 0, maxX: KB.w, maxY: KB.h },
		keyboardCenter: [KB.w / 2, KB.h / 2]
	};

	const REACTIVE_SAMPLES: [number, number, number][] = [
		[2, 1, 0.06],
		[5, 3, 0.24],
		[8, 2, 0.03],
		[10, 1, 0.48],
		[12, 3, 0.16],
		[4, 0, 0.62],
		[13, 2, 0.36]
	];

	let canvas: HTMLCanvasElement | undefined = $state();
	let visible = $state(false);
	let reduced = $state(reducedMotion());
	let resizeTick = $state(0);
	let presses: PreviewPress[] = [];
	let nextPress = 0;

	const shouldAnimate = $derived(visible && active && !paused && !reduced);

	/** Preserve exact LED colour when lit; give dark/off cells a warm graphite cap floor so they read as keys. */
	function capFill([cr, cg, cb]: Rgb): string {
		const lum = Math.max(cr, cg, cb) / 255;
		const floor = Math.max(0, 1 - lum * 4);
		const r = Math.round(cr + 30 * floor);
		const g = Math.round(cg + 28 * floor);
		const b = Math.round(cb + 26 * floor);
		return `rgb(${r} ${g} ${b})`;
	}

	function prepareCanvas() {
		const cv = canvas;
		if (!cv) return null;
		const dpr = Math.min(devicePixelRatio || 1, 2);
		const w = cv.clientWidth;
		const h = cv.clientHeight;
		if (!w || !h) return null;
		const tw = Math.round(w * dpr);
		const th = Math.round(h * dpr);
		if (cv.width !== tw || cv.height !== th) {
			cv.width = tw;
			cv.height = th;
		}
		const g = cv.getContext('2d');
		if (!g) return null;
		g.setTransform(dpr, 0, 0, dpr, 0, 0);
		g.fillStyle = '#100f0e';
		g.fillRect(0, 0, w, h);
		const gap = 1.5;
		const kw = (w - gap * (COLS + 1)) / COLS;
		const kh = (h - gap * (ROWS + 1)) / ROWS;
		return { g, gap, kw, kh };
	}

	function drawCap(g: CanvasRenderingContext2D, gap: number, kw: number, kh: number, c: number, r: number, color: Rgb) {
		g.fillStyle = capFill(color);
		g.beginPath();
		g.roundRect(gap + c * (kw + gap), gap + r * (kh + gap), kw, kh, 1.5);
		g.fill();
	}

	function drawStill(snap: LayerEffect) {
		const ctx = prepareCanvas();
		if (!ctx) return;
		const { g, gap, kw, kh } = ctx;

		if (snap.kind === 'spectrum') {
			const period = Math.max(snap.period_s, 0.5);
			for (let r = 0; r < ROWS; r++) {
				const at = frameWith(snap, (r / ROWS) * period, 1, 1, baseInputs);
				const [x, y] = cell(0, r);
				const color = at('', '', x, y);
				for (let c = 0; c < COLS; c++) drawCap(g, gap, kw, kh, c, r, color);
			}
			return;
		}

		if (snap.kind === 'breathing') {
			const period = Math.max(snap.period_s, 0.5);
			const cycles = snap.colors.length === 0 ? 3 : snap.colors.length === 1 ? 1 : 2;
			for (let c = 0; c < COLS; c++) {
				const tc = ((c + 0.5) / COLS) * period * cycles;
				const at = frameWith(snap, tc, 1, 1, baseInputs);
				const [x, y] = cell(c, 0);
				const color = at('', '', x, y);
				for (let r = 0; r < ROWS; r++) drawCap(g, gap, kw, kh, c, r, color);
			}
			return;
		}

		let t = STILL;
		let inputs: Inputs = baseInputs;
		if (snap.kind === 'reactive') {
			const fade = Math.max(snap.fade_s, 0.05);
			const stillPresses: PreviewPress[] = REACTIVE_SAMPLES.map(([c, r, frac]) => {
				const [x, y] = cell(c, r);
				return { x, y, t: t - frac * fade };
			});
			inputs = { ...baseInputs, presses: stillPresses };
		} else if (snap.kind === 'ripple') {
			const fade = Math.max(snap.fade_s, 0.05);
			const speed = Math.max(snap.speed, 0.5);
			const [x1, y1] = cell(5, 2);
			const [x2, y2] = cell(11, 3);
			const age1 = Math.min(fade * 0.42, 3.1 / speed);
			const age2 = Math.min(fade * 0.25, 1.8 / speed);
			inputs = {
				...baseInputs,
				presses: [
					{ x: x1, y: y1, t: t - age1 },
					{ x: x2, y: y2, t: t - age2 }
				]
			};
		} else if (snap.kind === 'audio_meter') {
			inputs = { ...baseInputs, audio: 0.72 };
		} else if (snap.kind === 'static' || snap.kind === 'off') {
			t = 0;
		}

		const at = frameWith(snap, t, 1, 1, inputs);
		for (let r = 0; r < ROWS; r++) {
			for (let c = 0; c < COLS; c++) {
				const [x, y] = cell(c, r);
				drawCap(g, gap, kw, kh, c, r, at('', '', x, y));
			}
		}
	}

	function drawLive(t: number, snap: LayerEffect) {
		const ctx = prepareCanvas();
		if (!ctx) return;
		const { g, gap, kw, kh } = ctx;

		if (snap.kind === 'reactive' || snap.kind === 'ripple') {
			presses = presses.filter((p) => t - p.t < 3);
			if (presses.length === 0 || t >= nextPress) {
				const [x, y] = cell(Math.floor(Math.random() * COLS), Math.floor(Math.random() * ROWS));
				presses.push({ x, y, t });
				nextPress = t + 0.35 + Math.random() * 0.45;
			}
		}
		const inputs: Inputs = {
			...baseInputs,
			presses,
			audio: Math.max(0, Math.min(1, 0.5 + 0.3 * Math.sin(t * 2.3) + 0.15 * Math.sin(t * 7.1)))
		};
		const at = frameWith(snap, t, 1, 1, inputs);
		for (let r = 0; r < ROWS; r++) {
			for (let c = 0; c < COLS; c++) {
				const [x, y] = cell(c, r);
				drawCap(g, gap, kw, kh, c, r, at('', '', x, y));
			}
		}
	}

	onMount(() => {
		const stopMotion = onReducedMotionChange((r) => (reduced = r));
		const io = new IntersectionObserver(([e]) => (visible = e.isIntersecting));
		const ro = new ResizeObserver(() => resizeTick++);
		if (canvas) {
			io.observe(canvas);
			ro.observe(canvas);
		}
		return () => {
			io.disconnect();
			ro.disconnect();
			stopMotion();
		};
	});

	$effect(() => {
		const snap = $state.snapshot(fx) as LayerEffect;
		const animate = shouldAnimate;
		void canvas;
		void resizeTick;
		if (!animate) {
			drawStill(snap);
			return;
		}
		presses = [];
		nextPress = 0;
		const stop = onTick((t, isStill) => (isStill ? drawStill(snap) : drawLive(t, snap)));
		return stop;
	});
</script>

<canvas bind:this={canvas} aria-hidden="true"></canvas>

<style>
	canvas {
		display: block;
		width: 100%;
		height: 100%;
		border-radius: var(--radius-sm);
	}
</style>
