<script lang="ts">
	import {
		TYPES,
		activityPath,
		actorOf,
		describe,
		describeRun,
		entryKey,
		eventsPath,
		fold,
		gather,
		rulesOf
	} from '#lib/activity.js';
	import { api } from '#lib/api.js';
	import Problem from '#lib/components/Problem.svelte';
	import Sentence from '#lib/components/Sentence.svelte';
	import Time from '#lib/components/Time.svelte';
	import { ACTIVITY } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { RegistryEvents } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let filter = $derived(data.filter);
	let events = $derived(data.list.events);
	let next = $derived(data.list.next);
	let entries = $derived(fold(events));
	let admin = $derived(data.viewer?.admin === true);
	let loading = $state(false);
	let failed = $state<unknown>(null);

	async function more() {
		if (next === null) {
			return;
		}
		loading = true;
		failed = null;
		try {
			const read = (after: string | null) => api<RegistryEvents>(fetch, eventsPath(filter, after));
			const page = await gather(read, next);
			events = [...events, ...page.events];
			next = page.next;
		} catch (err) {
			failed = err;
		} finally {
			loading = false;
		}
	}
</script>

<svelte:head>
	<title>{titleOf(ACTIVITY.name)}</title>
</svelte:head>

<h1>Activity</h1>
<p class="muted intro">
	{#if admin}
		What was pushed, deleted and changed in the registry, the most recent first.
	{:else}
		What was pushed and deleted in the repositories you may pull from, what changed in the
		namespaces you are an admin of, and what changed of you and your tokens, the most recent first.
	{/if}
</p>

<div class="filters">
	<nav class="types" aria-label="Type of events">
		{#each TYPES as type (type.value)}
			<a
				href={activityPath({ ...filter, type: type.value })}
				aria-current={filter.type === type.value ? 'page' : undefined}
			>
				{type.label}
			</a>
		{/each}
	</nav>
	<form role="search" method="GET" action="/activity">
		{#if filter.type !== ''}<input type="hidden" name="type" value={filter.type} />{/if}
		<label class="offscreen" for="repository">Events of a repository</label>
		<input
			id="repository"
			type="search"
			name="repository"
			placeholder="Events of a repository"
			value={filter.repository}
			autocomplete="off"
			spellcheck="false"
		/>
	</form>
</div>

{#if data.problem !== null}
	<Problem error={data.problem} />
{:else if filter.repository !== ''}
	<p class="scope">
		Of <a href={`/repositories/${filter.repository}`}><code>{filter.repository}</code></a>
		only. <a href={activityPath({ ...filter, repository: '' })}>Show every repository</a>
	</p>
{/if}

{#if entries.length === 0}
	<div class="empty">
		{#if next !== null}
			<p>None of the most recent events concern what you may see.</p>
			<button type="button" class="button" onclick={more} disabled={loading}>
				{loading ? 'Looking…' : 'Look further back'}
			</button>
			{#if failed}<Problem error={failed} />{/if}
		{:else if data.problem === null}
			<p>Nothing of this kind has happened that you may see.</p>
		{/if}
	</div>
{:else}
	<ol class="feed">
		{#each entries as entry (entryKey(entry))}
			<li>
				{#if 'run' in entry}
					<div class="what">
						<details>
							<summary>
								<strong>Retention</strong>
								<Sentence parts={describeRun(entry.run)} />
							</summary>
							<ol class="run">
								{#each entry.run.events as event (event.id)}
									<li>
										<Sentence parts={describe(event, false)} />
										<span class="when"><Time at={event.at} /></span>
									</li>
								{/each}
							</ol>
						</details>
					</div>
					<span class="when"><Time at={entry.run.events[0].at} /></span>
				{:else}
					{@const rules = rulesOf(entry.event)}
					<div class="what">
						<strong>{actorOf(entry.event)}</strong>
						<Sentence parts={describe(entry.event)} />
						{#if rules !== null}
							<details>
								<summary>The rules</summary>
								<pre>{JSON.stringify(rules, null, 2)}</pre>
							</details>
						{/if}
					</div>
					<span class="when"><Time at={entry.event.at} /></span>
				{/if}
			</li>
		{/each}
	</ol>
	{#if next !== null}
		<div class="more">
			<button type="button" class="button" onclick={more} disabled={loading}>
				{loading ? 'Loading…' : 'Show more'}
			</button>
			{#if failed}<Problem error={failed} />{/if}
		</div>
	{/if}
{/if}

<style>
	.intro {
		max-width: 46rem;
	}

	.filters {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: 0.75rem 1.5rem;
		margin: 1.25rem 0 0.5rem;
	}

	.types {
		display: flex;
		flex-wrap: wrap;
		gap: 0.25rem 1rem;
	}

	.types a[aria-current='page'] {
		color: var(--text);
		font-weight: 600;
	}

	form {
		flex: 0 1 20rem;
	}

	.scope {
		color: var(--muted);
	}

	.feed,
	.run {
		list-style: none;
		margin: 0;
		padding: 0;
	}

	.feed {
		margin-top: 0.75rem;
		border-top: 1px solid var(--border);
	}

	.feed > li {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		justify-content: space-between;
		gap: 0.15rem 1rem;
		padding: 0.6rem 0;
		border-bottom: 1px solid var(--border);
	}

	.what {
		flex: 1 1 28rem;
		min-width: 0;
		overflow-wrap: anywhere;
	}

	.when {
		color: var(--muted);
		font-size: 0.9rem;
		white-space: nowrap;
	}

	.what summary {
		margin: 0;
	}

	.what summary strong {
		color: var(--text);
	}

	.run {
		margin-top: 0.4rem;
		padding-left: 0.9rem;
		border-left: 2px solid var(--border);
		max-height: 24rem;
		overflow-y: auto;
	}

	.run li {
		padding: 0.15rem 0;
	}

	.run .when {
		margin-left: 0.4rem;
	}

	pre {
		margin-top: 0.4rem;
		max-height: 20rem;
	}
</style>
