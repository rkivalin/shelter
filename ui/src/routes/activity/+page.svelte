<script lang="ts">
	import { untrack } from 'svelte';
	import {
		TYPES,
		activityPath,
		actorOf,
		describe,
		describeDeletion,
		describeRemoval,
		describeRun,
		descriptionOf,
		entryKey,
		eventsPath,
		fold,
		gather,
		nothingFound,
		rulesOf,
		wentWithRepository,
		type Part
	} from '#lib/activity.js';
	import { api } from '#lib/api.js';
	import ExactTimes from '#lib/components/ExactTimes.svelte';
	import Json from '#lib/components/Json.svelte';
	import More from '#lib/components/More.svelte';
	import Search from '#lib/components/Search.svelte';
	import Sentence from '#lib/components/Sentence.svelte';
	import Time from '#lib/components/Time.svelte';
	import { ACTIVITY } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { RegistryEvent, RegistryEvents } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let filter = $derived(data.filter);
	let events = $derived(data.list.events);
	let next = $derived(data.list.next);
	let entries = $derived(fold(events));
	/** What is in the search, which a link to another type takes along. */
	let typed = $state(untrack(() => data.filter.search));
	let admin = $derived(data.viewer?.admin === true);
	/** Whether every time shows to the second. */
	let exact = $state(false);
	let feed = $state<HTMLElement>();

	function read(after: string): Promise<RegistryEvents> {
		return gather((from) => api<RegistryEvents>(fetch, eventsPath(filter, from)), after);
	}

	function add(page: RegistryEvents) {
		events = [...events, ...page.events];
		next = page.next;
	}
</script>

<svelte:head>
	<title>{titleOf(ACTIVITY.name)}</title>
</svelte:head>

{#snippet folded(parts: Part[], events: RegistryEvent[], listed = events)}
	<div class="what">
		<details>
			<summary>
				<strong>{actorOf(events[0])}</strong>
				<Sentence {parts} />
			</summary>
			<ol class="folded">
				{#each listed as event (event.id)}
					<li>
						<Sentence parts={describe(event, false)} />
						<span class="when"><Time at={event.at} {exact} /></span>
					</li>
				{/each}
			</ol>
		</details>
	</div>
	<span class="when"><Time at={events[0].at} {exact} /></span>
{/snippet}

<h1>Activity</h1>
<p class="muted intro">
	{#if admin}
		What was pushed, deleted and changed in the registry, the most recent first.
	{:else}
		What was pushed, deleted and changed in the repositories you may pull from, what changed in the
		namespaces you are an admin of, and what changed of you and your tokens, the most recent first.
	{/if}
</p>

<div class="head">
	<nav class="types" aria-label="Type of events" data-sveltekit-reset="false">
		{#each TYPES as type (type.value)}
			<a
				href={activityPath({ type: type.value, search: typed })}
				aria-current={filter.type === type.value ? 'page' : undefined}
			>
				{type.label}
			</a>
		{/each}
	</nav>
	<div class="tools">
		<Search label="Search by repository" value={filter.search} bind:text={typed} />
		<ExactTimes bind:exact />
	</div>
</div>

{#if entries.length === 0}
	<div class="empty">
		<p>{nothingFound(filter, next !== null)}</p>
	</div>
{:else}
	<ol class="feed" bind:this={feed}>
		{#each entries as entry (entryKey(entry))}
			<li>
				{#if 'run' in entry}
					{@render folded(describeRun(entry.run), entry.run.events)}
				{:else if 'deletion' in entry}
					{@render folded(describeDeletion(entry.deletion), entry.deletion.events)}
				{:else if 'removal' in entry}
					{@render folded(
						describeRemoval(entry.removal),
						entry.removal.events,
						entry.removal.events.filter(wentWithRepository)
					)}
				{:else}
					{@const rules = rulesOf(entry.event)}
					{@const description = descriptionOf(entry.event)}
					<div class="what">
						<strong>{actorOf(entry.event)}</strong>
						<Sentence parts={describe(entry.event)} />
						{#if rules !== null}
							<details>
								<summary>The rules</summary>
								<div class="rules"><Json value={rules} label="The retention rules" /></div>
							</details>
						{/if}
						{#if description !== null}
							<details>
								<summary>The description</summary>
								<p class="description"><bdi>{description}</bdi></p>
							</details>
						{/if}
					</div>
					<span class="when"><Time at={entry.event.at} {exact} /></span>
				{/if}
			</li>
		{/each}
	</ol>
{/if}

<More
	list={data.list}
	{next}
	{read}
	onread={add}
	rows={() => feed?.querySelectorAll<HTMLElement>(':scope > li') ?? []}
	label={entries.length === 0 ? 'Look further back' : 'Show more'}
	working={entries.length === 0 ? 'Looking…' : 'Loading…'}
/>

<style>
	.intro {
		max-width: 46rem;
	}

	.head {
		margin: 1.25rem 0 0.75rem;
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

	.feed,
	.folded {
		list-style: none;
		margin: 0;
		padding: 0;
	}

	.feed {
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

	.folded {
		margin-top: 0.4rem;
		padding-left: 0.9rem;
		border-left: 2px solid var(--border);
		max-height: 24rem;
		overflow-y: auto;
	}

	.folded li {
		padding: 0.15rem 0;
	}

	.folded .when {
		margin-left: 0.4rem;
	}

	.rules {
		margin-top: 0.4rem;
	}

	/* Marks stacked on a letter draw over nothing around the text. */
	.description {
		clip-path: inset(0);
		max-width: 48rem;
		margin: 0.4rem 0 0;
		padding-left: 0.9rem;
		border-left: 2px solid var(--border);
		white-space: pre-wrap;
	}
</style>
