<script lang="ts">
	import Name from '#lib/components/Name.svelte';
	import { parts, type Phrase } from '#lib/phrase.js';

	let { phrase }: { phrase: Phrase } = $props();
</script>

{#each parts(phrase) as part, n (n)}{#if typeof part === 'string'}{part}{:else}<span>
			{#if part.code}<code><Name name={part.name} /></code>{:else}<Name
					name={part.name}
				/>{/if}{part.after}
		</span>{/if}{/each}

<style>
	span {
		display: inline-block;
		max-width: 100%;
		overflow-wrap: break-word;
	}
</style>
