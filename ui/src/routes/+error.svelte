<script lang="ts">
	import { page } from '$app/state';
	import { signInPath } from '#lib/api.js';
	import Crumbs from '#lib/components/Crumbs.svelte';
	import { sentence } from '#lib/format.js';
	import { REPOSITORIES, sectionsFor, wayBack } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';

	const HEADINGS: Record<number, string> = { 403: 'Not allowed', 404: 'Not found' };

	let heading = $derived(HEADINGS[page.status] ?? 'Something went wrong');
	let missing = $derived(page.status === 404);
	let unknown = $derived(missing && page.route.id === null);
	let what = $derived(
		unknown ? 'no such page' : (page.error?.message ?? 'the page could not be shown')
	);
	let back = $derived(
		wayBack(page.url.pathname, sectionsFor(page.data.viewer, page.data.readsPrincipals))
	);
</script>

<svelte:head>
	<title>{titleOf(heading, back)}</title>
</svelte:head>

<Crumbs crumbs={[back]} />
<h1>{heading}</h1>
<p class="muted">
	{sentence(what)}
	{#if missing && !unknown}
		It may not exist, or you may not be allowed to see it.
	{/if}
</p>
{#if missing && page.data.viewer === null}
	<p><a href={signInPath(page.url)}>Sign in</a> to see what you may pull.</p>
{/if}
<p>
	<a href={back.href}>{back === REPOSITORIES ? 'All repositories' : `Back to ${back.name}`}</a>
</p>
