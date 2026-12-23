<script lang="ts">
	import { page } from '$app/state';
	import Command from '#lib/components/Command.svelte';
	import RepositoryList from '#lib/components/RepositoryList.svelte';
	import Search from '#lib/components/Search.svelte';
	import { REPOSITORIES } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<svelte:head>
	<title>{titleOf(REPOSITORIES.name)}</title>
</svelte:head>

<div class="head">
	<h1>Repositories</h1>
	<div class="tools"><Search label="Search repositories" value={data.search} /></div>
</div>

{#if data.list.repositories.length > 0}
	<RepositoryList list={data.list} search={data.search} />
{:else}
	<div class="empty">
		{#if data.search !== ''}
			<p>No repository that you may pull from has “{data.search}” in its name.</p>
		{:else if data.viewer === null}
			<p>
				There is no public repository. <a href="/sign-in">Sign in</a> to see the ones you may pull from.
			</p>
		{:else}
			<p>There is no repository that you may pull from. A push creates one:</p>
			<Command command={`docker push ${page.url.host}/library/app:latest`} />
		{/if}
	</div>
{/if}

<style>
	.head {
		margin-bottom: 1.25rem;
	}
</style>
