<script lang="ts">
	import NewRobot from '#lib/components/NewRobot.svelte';
	import Time from '#lib/components/Time.svelte';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import { PRINCIPALS } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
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
</script>

<svelte:head>
	<title>{titleOf(PRINCIPALS.name)}</title>
</svelte:head>

<div class="head">
	<h1>Principals</h1>
	<div class="tools">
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
		{#if admin}
			<button
				type="button"
				class="button primary"
				onclick={(event) => dialogs.open(NewRobot, {}, event.currentTarget)}
			>
				New robot
			</button>
		{/if}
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

<style>
	.tools {
		display: flex;
		gap: 0.6rem;
	}

	.tools select {
		width: auto;
	}

	.tools input {
		width: 20rem;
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

	@media (max-width: 640px) {
		.head {
			display: grid;
			grid-template-columns: 1fr auto;
			gap: 0.75rem;
		}

		.tools {
			display: contents;
		}

		.tools select,
		.tools input {
			grid-column: 1 / -1;
			width: 100%;
		}

		.tools .button {
			grid-area: 1 / 2;
		}
	}
</style>
