<script lang="ts">
	import { Clicks } from '#lib/clicks.js';

	const clicks = new Clicks();
	let touch = false;

	// A press counts as its click does: it would move the focus.
	function onpress(event: MouseEvent) {
		const layer = (event.target as Element).closest('dialog');
		if (clicks.strays(layer, event.detail, event.timeStamp, touch)) {
			event.preventDefault();
			event.stopPropagation();
		}
	}

	// A held Enter presses what it was pressed on, and nothing that has the
	// focus after it.
	function onkeydown(event: KeyboardEvent) {
		if (event.key === 'Enter' && event.repeat && !(event.target instanceof HTMLTextAreaElement)) {
			event.preventDefault();
		}
	}
</script>

<svelte:window
	onpointerdowncapture={(event) => (touch = event.pointerType === 'touch')}
	onmousedowncapture={onpress}
	onclickcapture={onpress}
	onkeydowncapture={onkeydown}
/>
