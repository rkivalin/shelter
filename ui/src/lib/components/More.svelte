<script lang="ts" generics="Page extends { next: string | null }">
	import { tick } from 'svelte';
	import Problem from '#lib/components/Problem.svelte';
	import { focusFirst } from '#lib/focus.js';

	let {
		list,
		next,
		read,
		onread,
		rows,
		label = 'Show more',
		working = 'Loading…'
	}: {
		/** The first page of the list that shows. A page that comes once another list shows is dropped. */
		list: object;
		/** Where the next page begins, or `null` at the end of the list, where there is no button. */
		next: string | null;
		/** Asks for the page that begins at `next`. */
		read: (next: string) => Promise<Page>;
		/** Adds a page to the list. */
		onread: (page: Page) => void;
		/** What the list shows, an element for each entry. */
		rows: () => ArrayLike<HTMLElement>;
		label?: string;
		/** What the button says while a page is on its way. */
		working?: string;
	} = $props();

	/** The list that a page is on its way for. */
	let loading = $state.raw<object | null>(null);
	let failed = $state.raw<{ of: object; err: unknown } | null>(null);

	async function more() {
		if (next === null || loading === list) {
			return;
		}
		const of = list;
		const shown = rows().length;
		loading = of;
		failed = null;
		try {
			const page = await read(next);
			if (of !== list) {
				return;
			}
			onread(page);
		} catch (err) {
			failed = { of, err };
		} finally {
			if (loading === of) {
				loading = null;
			}
		}
		// The button that had the focus is gone with the last page.
		await tick();
		if (of === list && next === null && document.activeElement === document.body) {
			const all = rows();
			focusFirst(all[Math.min(shown, all.length - 1)]);
		}
	}
</script>

{#if next !== null}
	<div class="more">
		<button type="button" class="button" onclick={more} aria-disabled={loading === list}>
			{loading === list ? working : label}
		</button>
		{#if failed?.of === list}<Problem error={failed.err} entered={false} />{/if}
	</div>
{/if}

<style>
	.more {
		margin-top: 1rem;
	}
</style>
