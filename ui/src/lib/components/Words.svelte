<script lang="ts">
	import { parts, pieces, type Phrase } from '#lib/phrase.js';

	let { phrase }: { phrase: Phrase } = $props();
</script>

{#snippet broken(name: string)}
	{#each pieces(name) as piece, n (n)}{#if n > 0}<wbr />{/if}{piece}{/each}
{/snippet}

{#each parts(phrase) as part, n (n)}{#if typeof part === 'string'}{part}{:else}<span>
			{#if part.code}<code>{@render broken(part.name)}</code>{:else}{@render broken(
					part.name
				)}{/if}{part.after}
		</span>{/if}{/each}

<style>
	span {
		display: inline-block;
		max-width: 100%;
		overflow-wrap: break-word;
	}
</style>
