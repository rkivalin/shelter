<script lang="ts">
	import { untrack } from 'svelte';
	import { afterNavigate, beforeNavigate, goto } from '$app/navigation';
	import { navigating, page } from '$app/state';
	import { follows, searchPath, textAfter } from '#lib/search.js';

	let {
		label,
		value,
		text = $bindable(untrack(() => value)),
		searchable = true
	}: {
		/** What it searches, as in `Search repositories`. */
		label: string;
		/** The `search` in the address of the page, which this sets as one types. */
		value: string;
		/** What is in the field, for a link to another address of the page to carry along. */
		text?: string;
		/** Whether there is anything to search. The field stays once it has shown, as one may be in it. */
		searchable?: boolean;
	} = $props();

	const id = $props.id();

	let shown = $state(untrack(() => searchable));
	/** Set while what is typed waits to be searched for. */
	let timer: ReturnType<typeof setTimeout> | undefined;

	$effect.pre(() => {
		if (searchable) {
			shown = true;
		}
	});

	function stop() {
		clearTimeout(timer);
		timer = undefined;
	}

	function search() {
		stop();
		goto(searchPath(page.url, navigating.to?.url, text), { replace: true, reset: false });
	}

	function oninput() {
		stop();
		timer = setTimeout(search, 200);
	}

	beforeNavigate((way) => {
		if (!follows(way)) {
			stop();
		}
	});

	afterNavigate(({ type }) => {
		text = textAfter(type, value, text, timer !== undefined);
	});
</script>

{#if shown}
	<form
		role="search"
		onsubmit={(event) => {
			event.preventDefault();
			search();
		}}
	>
		<label class="offscreen" for={id}>{label}</label>
		<input
			{id}
			type="search"
			name="search"
			placeholder={label}
			bind:value={text}
			{oninput}
			autocomplete="off"
			autocapitalize="none"
			spellcheck="false"
		/>
	</form>
{/if}
