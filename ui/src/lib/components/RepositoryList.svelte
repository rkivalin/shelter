<script lang="ts">
	import { api } from '#lib/api.js';
	import More from '#lib/components/More.svelte';
	import Time from '#lib/components/Time.svelte';
	import { repositoriesPath } from '#lib/repositories.js';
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

<div class="scroll">
	<table class={['table', { blocks: namespace !== undefined }]} bind:this={table}>
		<thead>
			<tr>
				<th>Name</th>
				{#if namespace === undefined}<th class="wide">Namespace</th>{/if}
				<th>Last push</th>
			</tr>
		</thead>
		<tbody>
			{#each repositories as repository (repository.name)}
				<tr>
					<td class="key">
						<a class="name" href={`/repositories/${repository.name}`}>{repository.name}</a>
						{#if namespace === undefined && repository.visibility === 'public'}<span class="chip">
								public
							</span>{/if}
					</td>
					{#if namespace === undefined}
						<td class="wide mono muted">
							{#if repository.namespace_id === null}
								{repository.namespace || '(root)'}
							{:else}
								<a href={`/namespaces/${repository.namespace_id}`}>
									{repository.namespace || '(root)'}
								</a>
							{/if}
						</td>
					{/if}
					<td class="muted" data-label="Last push"><Time at={repository.last_push_at} /></td>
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
	.name {
		font-weight: 500;
		margin-right: 0.4rem;
		overflow-wrap: anywhere;
	}
</style>
