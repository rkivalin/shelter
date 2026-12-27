<script lang="ts">
	import { onNavigate } from '$app/navigation';
	import { clicks, timeOf } from '#lib/clicks.js';

	const CONTROL = 'a, button, input, select, textarea, label, summary';

	let touch = false;
	/** The text area that Enter went down in. */
	let breaking: HTMLTextAreaElement | null = null;

	// It comes before the new page shows.
	onNavigate(() => clicks.navigated());

	function dialogOf(event: Event): Element | null {
		return (event.target as Element).closest('dialog');
	}

	function stop(event: Event) {
		event.preventDefault();
		event.stopPropagation();
	}

	function at(event: Event): number {
		return timeOf(event.timeStamp, performance.now());
	}

	// It would move the focus, and it comes for a tap too.
	function onmousedown(event: MouseEvent) {
		const target = event.target as Element;
		const press = {
			dialog: dialogOf(event),
			control: target.closest(CONTROL),
			x: event.clientX,
			y: event.clientY,
			at: at(event),
			detail: event.detail,
			touch
		};
		if (clicks.press(press)) {
			stop(event);
		}
	}

	// A click that the keyboard made, as Enter in a field does on the button
	// that submits, has no number and ends no press.
	function onclick(event: MouseEvent) {
		const time = at(event);
		if (event.detail > 0 ? clicks.click(time) : clicks.early(dialogOf(event), time)) {
			stop(event);
		}
	}

	// A held Enter presses what it was pressed on, and nothing that has the
	// focus after it. Only in a text area does it go on, with a line break each
	// time, unless it went down elsewhere or before anyone saw the dialog there.
	function onkeydown(event: KeyboardEvent) {
		if (event.key !== 'Enter') {
			return;
		}
		const area = event.target instanceof HTMLTextAreaElement ? event.target : null;
		const early = area !== null && clicks.early(dialogOf(event), at(event));
		if (!event.repeat) {
			breaking = early ? null : area;
		}
		if (early || (event.repeat && (area === null || area !== breaking))) {
			event.preventDefault();
		}
	}
</script>

<svelte:window
	onpointerdowncapture={(event) => (touch = event.pointerType === 'touch')}
	onmousedowncapture={onmousedown}
	onclickcapture={onclick}
	onkeydowncapture={onkeydown}
/>
