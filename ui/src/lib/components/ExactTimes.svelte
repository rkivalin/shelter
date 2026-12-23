<script lang="ts">
	let {
		exact = $bindable()
	}: {
		/** Whether every time of the list shows to the second. */
		exact: boolean;
	} = $props();
</script>

<button type="button" class="button" aria-pressed={exact} onclick={() => (exact = !exact)}>
	Exact times
</button>

<style>
	.button {
		padding: 0.2rem 0.7rem;
		background: none;
		font-size: 0.93rem;
		font-weight: 400;
	}

	.button[aria-pressed='true'] {
		border-color: var(--accent);
		background: var(--surface);
		color: var(--accent);
	}
</style>
