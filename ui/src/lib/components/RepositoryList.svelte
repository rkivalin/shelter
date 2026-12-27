<script lang="ts">
	import { api } from '#lib/api.js';
	import More from '#lib/components/More.svelte';
	import Name from '#lib/components/Name.svelte';
	import Time from '#lib/components/Time.svelte';
	import { firstLine, repositoriesPath } from '#lib/repositories.js';
	import type { Repositories } from '#lib/types.js';

	let {
		list,
		search,
		namespace
	}: {
		/** The first page of the repositories, which has one at least. */
		list: Repositories;
		/** The part of their names that the list was asked for. */
		search: string;
		/** The id of the namespace that the list was asked for, which it then doesn't show. */
		namespace?: number;
	} = $props();

	let repositories = $derived(list.repositories);
	let next = $derived(list.next);
	let table: HTMLTableElement;

	function add(page: Repositories) {
		repositories = [...repositories, ...page.repositories];
		next = page.next;
	}
</script>

{#snippet prefix(name: string)}
	<Name name={name || '(root)'} />
{/snippet}

<div class="scroll">
	<table class="table blocks" bind:this={table}>
		<thead>
			<tr>
				<th>Name</th>
				{#if namespace === undefined}
					<th>Namespace</th>
					<th>Visibility</th>
				{/if}
				<th>Last push</th>
			</tr>
		</thead>
		<tbody>
			{#each repositories as repository (repository.name)}
				{@const { name, description, namespace_id, visibility } = repository}
				<tr>
					<td class="key name">
						<a href={`/repositories/${name}`}><Name {name} /></a>
						{#if description !== ''}
							<div class="description" dir="auto">{firstLine(description)}</div>
						{/if}
					</td>
					{#if namespace === undefined}
						<td class="prefix" data-label="Namespace">
							{#if namespace_id === null}
								<span class="mono">{@render prefix(repository.namespace)}</span>
							{:else}
								<a class="mono" href={`/namespaces/${namespace_id}`}>
									{@render prefix(repository.namespace)}
								</a>
							{/if}
						</td>
						<td data-label="Visibility">
							<span class="chip" class:strong={visibility === 'public'}>{visibility}</span>
						</td>
					{/if}
					<td class="date muted" data-label="Last push"><Time at={repository.last_push_at} /></td>
				</tr>
			{/each}
		</tbody>
	</table>
</div>
<More
	{list}
	{next}
	read={(after) => api<Repositories>(fetch, repositoriesPath({ search, namespace, after }))}
	onread={add}
	rows={() => table.querySelectorAll<HTMLElement>('tbody tr')}
/>

<style>
	/* A long name breaks between its parts, and inside one only where that alone is too long. */
	.name {
		min-width: 14rem;
		font-weight: 500;
		overflow-wrap: anywhere;
	}

	/* It takes the width that the column has without it, and is cut off there, at
	   the end of the text in either direction of writing. */
	.description {
		contain: inline-size;
		overflow: hidden;
		text-align: left;
		text-overflow: ellipsis;
		white-space: nowrap;
		font-size: 0.9rem;
		font-weight: 400;
		color: var(--muted);
	}

	.prefix {
		min-width: 9rem;
		overflow-wrap: anywhere;
	}

	.date {
		white-space: nowrap;
	}
</style>
