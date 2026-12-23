<script lang="ts">
	let {
		label,
		looking
	}: {
		/** The name of the button that this is in. */
		label: string;
		/** Whether the page waits for the answer to its press. The button says so and keeps its size. */
		looking: boolean;
	} = $props();
</script>

<span class="both">
	<span class:away={looking}>{label}</span>
	<span class:away={!looking}>Looking…</span>
</span>

<style>
	.both {
		display: grid;
		justify-items: center;
	}

	.both > span {
		grid-area: 1 / 1;
	}

	.away {
		visibility: hidden;
	}
</style>
