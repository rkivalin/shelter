<script lang="ts">
	import { pieces } from '#lib/phrase.js';

	let {
		name
	}: {
		/** A name, a reference or a word of a command, which breaks between lines after its separators first. */
		name: string;
	} = $props();
</script>

{#each pieces(name) as piece, n (n)}{#if n > 0}<wbr />{/if}{piece}{/each}
