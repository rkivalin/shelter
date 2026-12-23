<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';

	let {
		text,
		onstay,
		onleave
	}: {
		/** What is lost, in a sentence. */
		text: string;
		/** Called for Stay, for Escape and for a click outside. */
		onstay: () => void;
		onleave: () => void;
	} = $props();
</script>

<Modal title={['Leave without saving?']} described onleave={onstay} onsubmit={onleave}>
	<p>{text}</p>
	{#snippet foot()}
		<button type="button" class="button" onclick={onstay}>Stay</button>
		<button type="submit" class="button">Discard and leave</button>
	{/snippet}
</Modal>
