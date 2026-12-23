<script lang="ts">
	import { page } from '$app/state';
	import Crumbs from '#lib/components/Crumbs.svelte';
	import Tabs from '#lib/components/Tabs.svelte';
	import { formatTime } from '#lib/format.js';
	import { logsIn, tabsOf } from '#lib/principals.js';
	import { PRINCIPALS } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	let principal = $derived(data.principal);
	let self = $derived(data.viewer?.id === principal.id);
	let tabs = $derived(tabsOf(principal, data.viewer));
	let named = $derived(tabs.slice(1).find(({ href }) => href === page.url.pathname));
</script>

<svelte:head>
	<title>{titleOf(principal.name, data.readsPrincipals ? PRINCIPALS : undefined, named)}</title>
</svelte:head>

{#if data.readsPrincipals}
	<Crumbs crumbs={[PRINCIPALS]} />
{/if}
<div class="title">
	<h1>{principal.name}</h1>
	<span class="chips">
		<span class="chip">{principal.kind}</span>
		{#if principal.admin}<span class="chip strong">admin</span>{/if}
		{#if principal.disabled}<span class="chip">disabled</span>{/if}
		{#if principal.managed}<span class="chip">managed</span>{/if}
		{#if self}<span class="chip">you</span>{/if}
	</span>
</div>
<p class="facts-line">
	<span>{logsIn(principal)}</span>
	<span>created {formatTime(principal.created_at)}</span>
</p>
{#if principal.managed}
	<p class="notice">
		{#if self}
			The principals file manages you: it says whether you are a global admin, and you are enabled
			while the file has you.
		{:else}
			The principals file manages this robot: it says whether the robot is a global admin, and the
			robot is enabled while the file has it.
		{/if}
		Grants and tokens aren't in the file.
	</p>
{/if}
{#if tabs.length > 0}<Tabs label={`Parts of ${principal.name}`} {tabs} />{/if}

{#key principal.id}
	{@render children()}
{/key}

<style>
	.title {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.35rem 0.6rem;
	}

	h1 {
		min-width: 0;
	}

	.notice {
		max-width: 48rem;
		margin: 1rem 0 0;
	}
</style>
