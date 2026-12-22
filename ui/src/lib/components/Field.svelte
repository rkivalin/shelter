<script lang="ts">
	import type { Snippet } from 'svelte';
	import Words from '#lib/components/Words.svelte';
	import type { Phrase } from '#lib/phrase.js';

	/** The attributes that tie a control to its label, its hint and its error. */
	interface Attributes {
		id: string;
		'aria-invalid': 'true' | undefined;
		'aria-describedby': string | undefined;
	}

	let {
		label,
		wrong = null,
		hint,
		control
	}: {
		label: string;
		/** What is wrong with what was entered. */
		wrong?: Phrase | null;
		/** What to enter, under the control. */
		hint?: Snippet;
		/** The input or the select, which takes the attributes that it is given. */
		control: Snippet<[Attributes]>;
	} = $props();

	const id = $props.id();

	let descriptions = $derived([
		...(hint === undefined ? [] : [`${id}-hint`]),
		...(wrong === null ? [] : [`${id}-wrong`])
	]);
</script>

<div class="field">
	<label for={id}>{label}</label>
	{@render control({
		id,
		'aria-invalid': wrong === null ? undefined : 'true',
		'aria-describedby': descriptions.length === 0 ? undefined : descriptions.join(' ')
	})}
	{#if hint}<p class="hint" id={`${id}-hint`}>{@render hint()}</p>{/if}
	{#if wrong !== null}<p class="error" role="alert" id={`${id}-wrong`}>
			<Words phrase={wrong} />
		</p>{/if}
</div>

<style>
	p {
		margin: 0.35rem 0 0;
	}

	.error {
		font-size: 0.93rem;
	}
</style>
