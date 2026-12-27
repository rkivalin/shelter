<script lang="ts">
	import { invalidate } from '$app/navigation';
	import { activityPath } from '#lib/activity.js';
	import { api } from '#lib/api.js';
	import { ask } from '#lib/ask.js';
	import Command from '#lib/components/Command.svelte';
	import Copy from '#lib/components/Copy.svelte';
	import Crumbs from '#lib/components/Crumbs.svelte';
	import DescriptionDialog from '#lib/components/DescriptionDialog.svelte';
	import ExactTimes from '#lib/components/ExactTimes.svelte';
	import More from '#lib/components/More.svelte';
	import Name from '#lib/components/Name.svelte';
	import Text from '#lib/components/Text.svelte';
	import Time from '#lib/components/Time.svelte';
	import { crumbsOf } from '#lib/crumbs.js';
	import { dialogs } from '#lib/dialogs.svelte.js';
	import {
		counted,
		formatSize,
		isUnknownPlatform,
		kindOf,
		pullCommands,
		referrerLabel,
		shortDigest
	} from '#lib/format.js';
	import { wentWith } from '#lib/manifests.js';
	import { coded } from '#lib/phrase.js';
	import { afterDeleting } from '#lib/repositories.js';
	import { REPOSITORIES } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { Deleted, Repository, Tag, Tags } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let repository = $derived(data.repository);
	let tags = $derived(data.tags.tags);
	let next = $derived(data.tags.next);

	let path = $derived(`/repositories/${repository.name}`);
	let pushing = $derived(repository.permissions.includes('push'));
	let deleting = $derived(repository.permissions.includes('delete'));

	/** Whether the push of every tag shows to the second. */
	let exact = $state(false);
	let table = $state<HTMLTableElement>();

	function read(after: string): Promise<Tags> {
		const query = new URLSearchParams({ sort: data.sort, after });
		return api<Tags>(fetch, `/api/v1/repositories/${repository.name}/-/tags?${query}`);
	}

	function add(page: Tags) {
		tags = [...tags, ...page.tags];
		next = page.next;
	}

	function describe(button: HTMLButtonElement) {
		dialogs.open(DescriptionDialog, { repository, onstored }, button);
	}

	async function onstored(stored: Repository) {
		await dropAhead();
		// The page of another repository may have come under the dialog.
		if (stored.name === repository.name) {
			repository = stored;
		}
	}

	/**
	 * Drops the page that SvelteKit loaded ahead for a link, which has what was
	 * there before a change. This page loads nothing again, as that would take
	 * away the rows of the later pages.
	 */
	function dropAhead(): Promise<void> {
		return invalidate(() => false);
	}

	function askDeleteAll(button: HTMLButtonElement) {
		const { name, namespace_id } = repository;
		const which = coded(name);
		ask(button, {
			title: ['Delete the repository ', which, '?'],
			text: [afterDeleting(repository.tags)],
			action: 'Delete repository',
			danger: true,
			async run() {
				const { tags, manifests } = await api<Deleted>(fetch, `/api/v1/repositories/${name}`, {
					method: 'DELETE'
				});
				return {
					said: ['Deleted the repository ', which, wentWith(tags, manifests, 'manifest')],
					path: namespace_id === null ? REPOSITORIES.href : `/namespaces/${namespace_id}`
				};
			}
		});
	}

	function askDelete(button: HTMLButtonElement, { name }: Tag) {
		const tag = coded(`${repository.name}:${name}`);
		const manifest = `/api/v1/repositories/${repository.name}/-/manifests/${name}`;
		ask(button, {
			title: ['Delete the tag ', tag, '?'],
			text: [
				'The tag goes and its manifest stays. To delete the image itself, delete the manifest on its page, which takes its tags along.'
			],
			action: 'Delete tag',
			danger: true,
			async run() {
				await api(fetch, manifest, { method: 'DELETE' });
				await dropAhead();
				tags = tags.filter((each) => each.name !== name);
				repository = { ...repository, tags: repository.tags - 1 };
				return { said: ['Deleted the tag ', tag] };
			}
		});
	}
</script>

<svelte:head>
	<title>{titleOf(repository.name, REPOSITORIES)}</title>
</svelte:head>

<Crumbs crumbs={crumbsOf(repository)} />
<div class="title">
	<h1><Name name={repository.name} /></h1>
	<span class="chip" class:strong={repository.visibility === 'public'}>
		{repository.visibility}
	</span>
	{#if data.viewer}
		<div class="beside">
			{#if pushing}
				<button type="button" class="button" onclick={(event) => describe(event.currentTarget)}>
					{repository.description === '' ? 'Add a description' : 'Edit description'}
				</button>
			{/if}
			<a class="button" href={activityPath({ type: '', search: repository.name })}>
				Activity of the repository
			</a>
			{#if deleting}
				<button
					type="button"
					class="button danger"
					onclick={(event) => askDeleteAll(event.currentTarget)}
				>
					Delete repository
				</button>
			{/if}
		</div>
	{/if}
</div>
{#if repository.description !== ''}
	<p class="description"><bdi><Text text={repository.description} /></bdi></p>
{/if}
<p class="facts-line">
	<span>{counted(repository.tags, 'tag', 'tags')}</span>
	<span>last push <Time at={repository.last_push_at} /></span>
	<span>
		you may
		<span class="chips">
			{#each repository.permissions as permission (permission)}
				<span class="chip">{permission}</span>
			{/each}
		</span>
	</span>
</p>

{#if tags.length === 0 && next === null}
	<div class="empty">
		<p>This repository has no tags.</p>
		{#if pushing}
			<Command command={`docker push ${repository.registry}/${repository.name}:latest`} />
		{/if}
	</div>
{:else}
	<section>
		<div class="head">
			<h2>Tags</h2>
			<nav class="sort" aria-label="Order of the tags" data-sveltekit-reset="false">
				<a href={path} aria-current={data.sort === 'pushed' ? 'page' : undefined}>Newest first</a>
				<a href={`${path}?sort=name`} aria-current={data.sort === 'name' ? 'page' : undefined}>
					By name
				</a>
			</nav>
			<ExactTimes bind:exact />
		</div>
		<div class="scroll">
			<table class="table blocks" bind:this={table}>
				<thead>
					<tr>
						<th>Tag</th>
						<th>Kind</th>
						<th>Digest</th>
						<th class="number">Size</th>
						<th>Pushed</th>
						<th class="change">
							<span class="offscreen">{deleting ? 'Pull and delete' : 'Pull'}</span>
						</th>
					</tr>
				</thead>
				<tbody>
					{#each tags as tag (tag.name)}
						{@const kind = kindOf(tag.media_type, tag.artifact_type)}
						{@const pull = pullCommands(
							repository.registry,
							repository.name,
							{ mediaType: tag.media_type, artifactType: tag.artifact_type, digest: tag.digest },
							tag.name
						)[0]}
						<tr>
							<td class="key tag">
								<a href={`${path}/-/manifests/${tag.name}`}><Name name={tag.name} /></a>
							</td>
							<td data-label="Kind">
								<div class="chips">
									<span class="chip" class:strong={kind !== 'image' && kind !== 'index'}>
										{kind}
									</span>
									{#each (tag.platforms ?? []).filter((each) => !isUnknownPlatform(each)) as platform (platform)}
										<span class="chip mono">{platform}</span>
									{/each}
									{#each tag.referrers as referrers (referrers.artifact_type)}
										<span class="chip">
											{referrerLabel(referrers.artifact_type, referrers.count)}
										</span>
									{/each}
								</div>
							</td>
							<td data-label="Digest">
								<a class="mono" href={`${path}/-/manifests/${tag.digest}`} title={tag.digest}>
									{shortDigest(tag.digest)}
								</a>
							</td>
							<td class="number" data-label="Size">{formatSize(tag.blob_size)}</td>
							<td class="muted" class:date={!exact} data-label="Pushed">
								<Time at={tag.pushed_at} {exact} />
							</td>
							<td class="change">
								<div class="buttons">
									<Copy text={pull} label="Copy pull" what={`command of ${tag.name}`} />
									{#if deleting}
										<button
											type="button"
											class="button danger"
											aria-label={`Delete the tag ${tag.name}`}
											onclick={(event) => askDelete(event.currentTarget, tag)}
										>
											Delete
										</button>
									{/if}
								</div>
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
		<More
			list={data.tags}
			{next}
			{read}
			onread={add}
			rows={() => table?.querySelectorAll<HTMLElement>('tbody tr') ?? []}
		/>
	</section>
{/if}

<style>
	.title {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.35rem 0.6rem;
	}

	h1 {
		min-width: 0;
	}

	.beside {
		display: flex;
		flex-wrap: wrap;
		gap: 0.4rem;
		margin-left: auto;
	}

	.beside .button {
		padding: 0.2rem 0.7rem;
		font-size: 0.93rem;
	}

	/* Marks stacked on a letter draw over nothing around the text, and the focus ring of a link shows whole. */
	.description {
		clip-path: inset(-4px);
		max-width: 48rem;
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}

	.head {
		margin: 1.4rem 0 0.75rem;
	}

	h2 {
		margin: 0;
	}

	.sort {
		margin-left: auto;
		display: flex;
		gap: 1rem;
		font-size: 0.9rem;
	}

	.sort a[aria-current='page'] {
		color: var(--text);
		font-weight: 600;
	}

	/* A long name breaks between its parts, and inside one only where that alone is too long. */
	.tag {
		min-width: min(12rem, 14vw);
		font-weight: 500;
		overflow-wrap: anywhere;
	}

	.date {
		white-space: nowrap;
	}

	@media (max-width: 640px) {
		.beside {
			margin: 0.3rem 0;
		}
	}
</style>
