<script lang="ts">
	import { goto } from '$app/navigation';
	import { api } from '#lib/api.js';
	import Problem from '#lib/components/Problem.svelte';
	import Time from '#lib/components/Time.svelte';
	import { named } from '#lib/phrase.js';
	import { status } from '#lib/status.svelte.js';
	import type { Principal } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let admin = $derived(data.viewer?.admin === true);

	let kind = $state<'all' | Principal['kind']>('all');
	let search = $state('');
	let shown = $derived(
		data.list.principals.filter(
			(principal) =>
				(kind === 'all' || principal.kind === kind) &&
				principal.name.toLowerCase().includes(search.trim().toLowerCase())
		)
	);

	let name = $state('');
	let makeAdmin = $state(false);
	let pending = $state(false);
	let failed = $state<unknown>(null);

	async function create(event: SubmitEvent) {
		event.preventDefault();
		pending = true;
		failed = null;
		status.clear();
		try {
			const created = await api<Principal>(fetch, '/api/v1/principals', {
				method: 'POST',
				body: JSON.stringify({ name, admin: makeAdmin })
			});
			await goto(`/principals/${created.id}`);
			status.say(['Created the robot ', named(created.name)]);
		} catch (err) {
			failed = err;
		} finally {
			pending = false;
		}
	}
</script>

<svelte:head>
	<title>Principals · shelter</title>
</svelte:head>

<div class="head">
	<h1>Principals</h1>
	<div class="filters">
		<label class="offscreen" for="kind">Kind</label>
		<select id="kind" bind:value={kind}>
			<option value="all">Users and robots</option>
			<option value="user">Users</option>
			<option value="robot">Robots</option>
		</select>
		<label class="offscreen" for="search">Search principals</label>
		<input
			id="search"
			type="search"
			bind:value={search}
			placeholder="Search principals"
			autocomplete="off"
			spellcheck="false"
		/>
	</div>
</div>
<p class="muted intro">
	Users sign in through single sign-on, and a robot logs in with an access token or, when the
	principals file manages it, with its password.
</p>

{#if shown.length === 0}
	<p class="empty">No principal matches.</p>
{:else}
	<div class="scroll">
		<table class="table">
			<thead>
				<tr>
					<th>Name</th>
					<th>Kind</th>
					<th class="wide">Created</th>
				</tr>
			</thead>
			<tbody>
				{#each shown as principal (principal.id)}
					<tr class:disabled={principal.disabled}>
						<td>
							<a class="name" href={`/principals/${principal.id}`}>{principal.name}</a>
							<span class="chips inline">
								{#if principal.admin}<span class="chip strong">admin</span>{/if}
								{#if principal.disabled}<span class="chip">disabled</span>{/if}
								{#if principal.managed}<span class="chip">managed</span>{/if}
								{#if principal.id === data.viewer?.id}<span class="chip">you</span>{/if}
							</span>
						</td>
						<td class="muted">{principal.kind}</td>
						<td class="wide muted"><Time at={principal.created_at} /></td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{/if}

{#if admin}
	<section>
		<h2>Create a robot</h2>
		<form onsubmit={create}>
			<label for="name">Name</label>
			<input
				id="name"
				bind:value={name}
				placeholder="deploy"
				autocomplete="off"
				spellcheck="false"
				required
			/>
			<label class="check">
				<input type="checkbox" bind:checked={makeAdmin} />
				Global admin, which may do everything in every namespace
			</label>
			<div class="actions">
				<button class="button primary" type="submit" disabled={pending}>Create robot</button>
			</div>
			<p class="hint">Its page then makes the tokens that it logs in with.</p>
			{#if failed}<Problem error={failed} />{/if}
		</form>
	</section>
{/if}

<style>
	.head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 1rem;
	}

	.filters {
		display: flex;
		gap: 0.5rem;
		flex: 0 1 30rem;
	}

	.filters select {
		flex: 0 0 auto;
		width: auto;
	}

	.intro {
		max-width: 48rem;
		margin: 0.75rem 0 1.25rem;
	}

	.name {
		font-weight: 500;
		margin-right: 0.4rem;
		overflow-wrap: anywhere;
	}

	.inline {
		display: inline-flex;
		vertical-align: baseline;
	}

	.disabled .name {
		color: var(--muted);
	}

	form {
		max-width: 36rem;
	}
</style>
