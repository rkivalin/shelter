<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { api } from '#lib/api.js';
	import Command from '#lib/components/Command.svelte';
	import Time from '#lib/components/Time.svelte';
	import { sentence } from '#lib/format.js';
	import type { Repositories } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let repositories = $derived(data.list.repositories);
	let next = $derived(data.list.next);
	let loading = $state(false);
	let failed = $state<string | null>(null);
	let timer: ReturnType<typeof setTimeout> | undefined;

	function search(event: Event) {
		const value = (event.currentTarget as HTMLInputElement).value.trim();
		clearTimeout(timer);
		timer = setTimeout(() => {
			const query = value === '' ? '' : `?${new URLSearchParams({ search: value })}`;
			goto(`/${query}`, { replace: true, reset: false });
		}, 200);
	}

	async function more() {
		if (next === null) {
			return;
		}
		loading = true;
		failed = null;
		const query = new URLSearchParams({ after: next });
		if (data.search !== '') {
			query.set('search', data.search);
		}
		try {
			const list = await api<Repositories>(fetch, `/api/v1/repositories?${query}`);
			repositories = [...repositories, ...list.repositories];
			next = list.next;
		} catch (err) {
			failed = err instanceof Error ? err.message : String(err);
		} finally {
			loading = false;
		}
	}
</script>

<svelte:head>
	<title>Repositories · shelter</title>
</svelte:head>

<div class="head">
	<h1>Repositories</h1>
	<form role="search" method="GET" action="/">
		<label class="offscreen" for="search">Search repositories</label>
		<input
			id="search"
			type="search"
			name="search"
			placeholder="Search repositories"
			value={data.search}
			oninput={search}
			autocomplete="off"
			spellcheck="false"
		/>
	</form>
</div>

{#if repositories.length === 0}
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
{:else}
	<div class="scroll">
		<table class="table">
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
			<button type="button" class="button" onclick={more} disabled={loading}>
				{loading ? 'Loading…' : 'Show more'}
			</button>
			{#if failed}<p class="error" role="alert">{sentence(failed)}</p>{/if}
		</div>
	{/if}
{/if}

<style>
	.head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 1rem;
		margin-bottom: 1.25rem;
	}

	form {
		flex: 0 1 22rem;
	}

	.name {
		font-weight: 500;
		margin-right: 0.4rem;
		overflow-wrap: anywhere;
	}
</style>
