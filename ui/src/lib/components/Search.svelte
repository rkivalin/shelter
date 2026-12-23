<script lang="ts">
	import { untrack } from 'svelte';
	import { afterNavigate, beforeNavigate, goto } from '$app/navigation';
	import { page } from '$app/state';
	import { addressWith } from '#lib/address.js';

	let {
		label,
		value,
		searchable = true
	}: {
		/** What it searches, as in `Search repositories`. */
		label: string;
		/** The `search` in the address of the page, which this sets as one types. */
		value: string;
		/** Whether there is anything to search. The field stays once it has shown, as one may be in it. */
		searchable?: boolean;
	} = $props();

	const id = $props.id();

	let typed = $state(untrack(() => value));
	let shown = $state(untrack(() => searchable));
	let timer: ReturnType<typeof setTimeout> | undefined;

	$effect.pre(() => {
		if (searchable) {
			shown = true;
		}
	});

	function search() {
		clearTimeout(timer);
		goto(addressWith(page.url, 'search', typed.trim()), { replace: true, reset: false });
	}

	function oninput() {
		clearTimeout(timer);
		timer = setTimeout(search, 200);
	}

	// A link that was followed goes on, whatever was typed right before it.
	// Another control of the list, such as a choice of what it shows, sets its
	// own part of the address, and the search still follows.
	beforeNavigate(({ type, from, to }) => {
		if (type !== 'goto' || from?.url.pathname !== to?.url.pathname) {
			clearTimeout(timer);
		}
	});

	// The answer to a search may come when more is typed already.
	afterNavigate(({ type }) => {
		if (type !== 'goto') {
			typed = value;
		}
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
			bind:value={typed}
			{oninput}
			autocomplete="off"
			autocapitalize="none"
			spellcheck="false"
		/>
	</form>
{/if}
