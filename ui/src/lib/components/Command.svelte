<script lang="ts">
	import Copy from '#lib/components/Copy.svelte';
	import Name from '#lib/components/Name.svelte';

	let {
		command,
		what
	}: {
		command: string;
		/** What the button copies, for a screen reader, where there is more than one. */
		what?: string;
	} = $props();
</script>

<div class="command">
	<code>
		{#each command.split(' ') as word, n (n)}{#if n > 0}{' '}{/if}<span>
				<Name name={word} />
			</span>{/each}
	</code>
	<Copy text={command} {what} />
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
		min-width: 0;
		overflow-wrap: anywhere;
	}

	/* A word that fits on a line stays whole, so that a command breaks at its spaces first. */
	span {
		display: inline-block;
		max-width: 100%;
	}
</style>
