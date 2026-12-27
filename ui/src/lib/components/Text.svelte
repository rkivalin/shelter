<script lang="ts">
	import { linesOf } from '#lib/text.js';

	let {
		text
	}: {
		/** Plain text, whose line breaks show and whose URLs are links. */
		text: string;
	} = $props();
</script>

{#each linesOf(text) as line, index (index)}
	{#if index > 0}<br />{/if}{#each line as piece, at (at)}
		{#if piece.href}<a href={piece.href}>{piece.text}</a>{:else}{piece.text}{/if}
	{/each}
{/each}

<style>
	/* Characters before a URL that turn the direction of writing would make it read as another one. */
	a {
		unicode-bidi: isolate;
	}
</style>
