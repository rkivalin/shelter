<script lang="ts">
	import { page } from '$app/state';
	import Command from '#lib/components/Command.svelte';
	import RepositoryList from '#lib/components/RepositoryList.svelte';
	import Search from '#lib/components/Search.svelte';
	import Words from '#lib/components/Words.svelte';
	import { exampleIn, takesNow } from '#lib/namespaces.js';
	import { namespaceNamed } from '#lib/phrase.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let namespace = $derived(data.namespace);
	let pulls = $derived(namespace.permissions.includes('pull'));
	let pushes = $derived(namespace.permissions.includes('push'));
</script>

<section>
	<div class="head">
		<h2>Repositories</h2>
		<div class="tools">
			<Search
				label={`Search in ${namespaceNamed(namespace.prefix).name}`}
				value={data.search}
				searchable={Boolean(namespace.repositories) || data.search !== ''}
			/>
		</div>
	</div>
	<p class="hint"><Words phrase={takesNow(namespace.prefix)} /></p>

	{#if data.list.repositories.length > 0}
		<RepositoryList list={data.list} search={data.search} namespace={namespace.id} />
	{:else}
		<div class="empty">
			{#if !pulls}
				<p>You may not pull from this namespace, so its repositories don't show.</p>
			{:else if data.search !== ''}
				<p>No repository here has “{data.search}” in its name.</p>
			{:else if pushes}
				<p>No repository is here yet. A push creates one:</p>
				<Command command={`docker push ${page.url.host}/${exampleIn(namespace.prefix)}:latest`} />
			{:else}
				<p>No repository is here yet.</p>
			{/if}
			{#if data.ungranted && data.search === ''}
				<p>
					Only global admins may push here for now.
					<a href={`/namespaces/${namespace.id}/access`} data-sveltekit-reset="false">
						Give others access
					</a>.
				</p>
			{/if}
		</div>
	{/if}
</section>

<style>
	.head {
		margin: 1.4rem 0 0.75rem;
	}

	h2 {
		margin: 0;
	}

	.hint {
		max-width: 48rem;
		margin: 0 0 0.75rem;
	}

	.empty a {
		text-decoration: underline;
	}
</style>
