<script lang="ts">
	import Copy from './Copy.svelte';

	let { command }: { command: string } = $props();
</script>

<div class="command">
	<code>{command}</code>
	<Copy text={command} />
</div>

<style>
	.command {
		display: flex;
		align-items: center;
		gap: 0.75rem;
		padding: 0.45rem 0.5rem 0.45rem 0.75rem;
		background: var(--surface);
		border: 1px solid var(--border);
		border-radius: var(--radius);
	}

	.command + :global(.command) {
		margin-top: 0.4rem;
	}

	code {
		flex: 1;
		overflow-x: auto;
		white-space: nowrap;
	}
</style>
