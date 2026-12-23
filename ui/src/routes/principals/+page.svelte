<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { addressWith } from '#lib/address.js';
	import NewRobot from '#lib/components/NewRobot.svelte';
	import Search from '#lib/components/Search.svelte';
	import Time from '#lib/components/Time.svelte';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import { filterOf, matching, noneOf } from '#lib/principals.js';
	import { PRINCIPALS, principalPath } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let admin = $derived(data.viewer?.admin === true);

	let filter = $derived(filterOf(page.url.searchParams));
	let shown = $derived(matching(data.list.principals, filter));

	function choose(kind: string) {
		goto(addressWith(page.url, 'kind', kind), { replace: true, reset: false });
	}
</script>

<svelte:head>
	<title>{titleOf(PRINCIPALS.name)}</title>
</svelte:head>

<div class="head">
	<h1>Principals</h1>
	<div class="tools">
		<label class="offscreen" for="kind">Kind</label>
		<select
			id="kind"
			value={filter.kind ?? ''}
			onchange={(event) => choose(event.currentTarget.value)}
		>
			<option value="">Users and robots</option>
			<option value="user">Users</option>
			<option value="robot">Robots</option>
		</select>
		<Search label="Search principals" value={filter.search} />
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
	<p class="empty">{noneOf(filter)}</p>
{:else}
	<table class="table blocks">
		<thead>
			<tr>
				<th class="who">Name</th>
				<th>Kind</th>
				<th>Created</th>
			</tr>
		</thead>
		<tbody>
			{#each shown as principal (principal.id)}
				<tr class:disabled={principal.disabled}>
					<td class="key">
						<a class="name" href={principalPath(principal.id)}>{principal.name}</a>
						<span class="chips inline">
							{#if principal.admin}<span class="chip strong">admin</span>{/if}
							{#if principal.disabled}<span class="chip">disabled</span>{/if}
							{#if principal.managed}<span class="chip">managed</span>{/if}
							{#if principal.id === data.viewer?.id}<span class="chip">you</span>{/if}
						</span>
					</td>
					<td data-label="Kind"><span class="chip">{principal.kind}</span></td>
					<td class="muted" data-label="Created"><Time at={principal.created_at} /></td>
				</tr>
			{/each}
		</tbody>
	</table>
{/if}

<style>
	.intro {
		max-width: 48rem;
		margin: 0.75rem 0 1.25rem;
	}

	.table {
		table-layout: fixed;
	}

	.who {
		width: 60%;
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
</style>
