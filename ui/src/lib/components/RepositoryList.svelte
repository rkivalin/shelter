<script lang="ts">
	import { tick } from 'svelte';
	import { api } from '#lib/api.js';
	import Time from '#lib/components/Time.svelte';
	import { sentence } from '#lib/format.js';
	import { repositoriesPath } from '#lib/repositories.js';
	import type { Repositories } from '#lib/types.js';

	let {
		list,
		search
	}: {
		/** The first page of the repositories, which has one at least. */
		list: Repositories;
		/** The part of their names that the list was asked for. */
		search: string;
	} = $props();

	let repositories = $derived(list.repositories);
	let next = $derived(list.next);
	/** The list that the next page is on its way for. */
	let loading = $state.raw<Repositories | null>(null);
	let failed = $state.raw<{ of: Repositories; message: string } | null>(null);

	let table: HTMLTableElement;

	async function more() {
		if (next === null || loading === list) {
			return;
		}
		const of = list;
		const shown = repositories.length;
		loading = of;
		failed = null;
		try {
			const page = await api<Repositories>(fetch, repositoriesPath({ search, after: next }));
			if (of !== list) {
				return;
			}
			repositories = [...repositories, ...page.repositories];
			next = page.next;
		} catch (err) {
			failed = { of, message: err instanceof Error ? err.message : String(err) };
		} finally {
			if (loading === of) {
				loading = null;
			}
		}
		// The button that had the focus is gone with the last page.
		if (of === list && next === null) {
			await tick();
			if (document.activeElement === document.body) {
				table.querySelectorAll<HTMLElement>('tbody tr')[shown]?.querySelector('a')?.focus();
			}
		}
	}
</script>

<div class="scroll">
	<table class="table" bind:this={table}>
		<thead>
			<tr>
				<th>Name</th>
				<th class="wide">Namespace</th>
				<th>Last push</th>
			</tr>
		</thead>
		<tbody>
			{#each repositories as repository (repository.name)}
				<tr>
					<td>
						<a class="name" href={`/repositories/${repository.name}`}>{repository.name}</a>
						{#if repository.visibility === 'public'}<span class="chip">public</span>{/if}
					</td>
					<td class="wide mono muted">
						{#if repository.namespace_id === null}
							{repository.namespace || '(root)'}
						{:else}
							<a href={`/namespaces/${repository.namespace_id}`}>
								{repository.namespace || '(root)'}
							</a>
						{/if}
					</td>
					<td class="muted"><Time at={repository.last_push_at} /></td>
				</tr>
			{/each}
		</tbody>
	</table>
</div>
{#if next !== null}
	<div class="more">
		<button type="button" class="button" onclick={more} aria-disabled={loading === list}>
			{loading === list ? 'Loading…' : 'Show more'}
		</button>
		{#if failed?.of === list}<p class="error" role="alert">{sentence(failed.message)}</p>{/if}
	</div>
{/if}

<style>
	.name {
		font-weight: 500;
		margin-right: 0.4rem;
		overflow-wrap: anywhere;
	}
</style>
