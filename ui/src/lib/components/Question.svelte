<script lang="ts">
	import type { Asked } from '#lib/ask.js';
	import Dialog from '#lib/components/Dialog.svelte';
	import Words from '#lib/components/Words.svelte';

	let { title, text, action, danger = false, run }: Asked = $props();
</script>

<Dialog {title} {action} {danger} described submit={run}>
	{#each text as paragraph, n (n)}
		<p><Words phrase={typeof paragraph === 'string' ? [paragraph] : paragraph} /></p>
	{/each}
</Dialog>
