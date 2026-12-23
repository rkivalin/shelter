<script lang="ts">
	import { untrack } from 'svelte';
	import { afterNavigate, beforeNavigate, goto } from '$app/navigation';
	import { page } from '$app/state';

	let {
		label,
		value
	}: {
		/** What it searches, as in `Search repositories`. */
		label: string;
		/** The `search` in the address of the page, which this sets as one types. */
		value: string;
	} = $props();

	const id = $props.id();

	let typed = $state(untrack(() => value));
	let timer: ReturnType<typeof setTimeout> | undefined;

	function search() {
		clearTimeout(timer);
		const text = typed.trim();
		const query = text === '' ? '' : `?${new URLSearchParams({ search: text })}`;
		goto(`${page.url.pathname}${query}`, { replace: true, reset: false });
	}

	function oninput() {
		clearTimeout(timer);
		timer = setTimeout(search, 200);
	}

	// A link that was followed goes on, whatever was typed right before it.
	beforeNavigate(() => clearTimeout(timer));

	// The answer to a search may come when more is typed already.
	afterNavigate(({ type }) => {
		if (type !== 'goto') {
			typed = value;
		}
	});
</script>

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
