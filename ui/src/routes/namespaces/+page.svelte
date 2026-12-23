<script lang="ts">
	import { page } from '$app/state';
	import NewNamespace from '#lib/components/NewNamespace.svelte';
	import Search from '#lib/components/Search.svelte';
	import Time from '#lib/components/Time.svelte';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import { matching } from '#lib/namespaces.js';
	import { NAMESPACES } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let all = $derived(data.list.namespaces);
	let search = $derived(page.url.searchParams.get('search') ?? '');
	let shown = $derived(matching(all, search));
	let admin = $derived(data.viewer?.admin === true);
</script>

<svelte:head>
	<title>{titleOf(NAMESPACES.name)}</title>
</svelte:head>

<div class="head">
	<h1>Namespaces</h1>
	<div class="tools">
		<Search label="Search namespaces" value={search} searchable={all.length > 0 || search !== ''} />
		{#if admin}
			<button
				type="button"
				class="button primary"
				onclick={(event) => dialogs.open(NewNamespace, {}, event.currentTarget)}
			>
				New namespace
			</button>
		{/if}
	</div>
</div>
<p class="muted intro">
	A namespace is a prefix of repository names, and a repository belongs to the longest one that its
	name begins with. Who may do what in a repository, whether anyone may pull from it and how long
	its tags stay are set on its namespace.
</p>

{#if shown.length > 0}
	<div class="scroll">
		<table class="table blocks">
			<thead>
				<tr>
					<th>Prefix</th>
					<th>Visibility</th>
					<th class="number">Repositories</th>
					<th>You may</th>
					<th>Created</th>
				</tr>
			</thead>
			<tbody>
				{#each shown as { id, prefix, visibility, repositories, permissions, created_at } (id)}
					<tr>
						<td class="key">
							<a class="prefix mono" href={`/namespaces/${id}`}>{prefix || '(root)'}</a>
						</td>
						<td data-label="Visibility">
							<span class="chip" class:strong={visibility === 'public'}>{visibility}</span>
						</td>
						<td class="number" class:none={repositories === null} data-label="Repositories">
							{repositories}
						</td>
						<td data-label="You may">
							<div class="chips">
								{#each permissions as permission (permission)}
									<span class="chip">{permission}</span>
								{/each}
							</div>
						</td>
						<td class="date muted" data-label="Created"><Time at={created_at} /></td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{:else}
	<div class="empty">
		{#if search !== ''}
			<p>No namespace has “{search}” in its prefix.</p>
		{:else if admin}
			<p>
				The registry has no namespace, so it refuses every push. Create the root namespace, with an
				empty prefix, to take every repository name, or one for each team.
			</p>
		{:else}
			<p>You have no grant in any namespace.</p>
		{/if}
	</div>
{/if}

<style>
	.intro {
		max-width: 48rem;
		margin: 0.75rem 0 1.25rem;
	}

	.prefix {
		font-weight: 500;
		overflow-wrap: anywhere;
	}

	.date {
		white-space: nowrap;
	}

	@media (min-width: 641px) {
		.number {
			padding-right: 2rem;
		}
	}
</style>
