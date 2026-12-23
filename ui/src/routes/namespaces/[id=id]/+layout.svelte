<script lang="ts">
	import { page } from '$app/state';
	import Crumbs from '#lib/components/Crumbs.svelte';
	import Tabs from '#lib/components/Tabs.svelte';
	import Time from '#lib/components/Time.svelte';
	import { counted } from '#lib/format.js';
	import { tabsOf } from '#lib/namespaces.js';
	import { namespaceNamed } from '#lib/phrase.js';
	import { NAMESPACES } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { LayoutProps } from './$types';

	let { data, children }: LayoutProps = $props();

	let namespace = $derived(data.namespace);
	let name = $derived(namespaceNamed(namespace.prefix).name);
	let tabs = $derived(tabsOf(namespace));
	let named = $derived(tabs.slice(1).find(({ href }) => href === page.url.pathname));
</script>

<svelte:head>
	<title>{titleOf(name, NAMESPACES, named)}</title>
</svelte:head>

<Crumbs crumbs={[NAMESPACES]} />
<div class="title">
	<h1>{name}</h1>
	<span class="chip" class:strong={namespace.visibility === 'public'}>{namespace.visibility}</span>
</div>
<p class="facts-line">
	{#if namespace.repositories !== null}
		<span>{counted(namespace.repositories, 'repository', 'repositories')}</span>
	{/if}
	<span>created <Time at={namespace.created_at} /></span>
	<span>
		you may
		<span class="chips">
			{#each namespace.permissions as permission (permission)}
				<span class="chip">{permission}</span>
			{/each}
		</span>
	</span>
</p>
{#if tabs.length > 0}<Tabs label={`Parts of ${name}`} {tabs} />{/if}

{#key namespace.id}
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
		font-family: var(--mono);
	}
</style>
