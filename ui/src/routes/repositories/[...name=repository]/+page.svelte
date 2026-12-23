<script lang="ts">
	import { activityPath } from '#lib/activity.js';
	import { api } from '#lib/api.js';
	import Command from '#lib/components/Command.svelte';
	import Copy from '#lib/components/Copy.svelte';
	import Crumbs from '#lib/components/Crumbs.svelte';
	import Time from '#lib/components/Time.svelte';
	import { crumbsOf } from '#lib/crumbs.js';
	import {
		formatSize,
		isUnknownPlatform,
		kindOf,
		pullCommands,
		referrerLabel,
		sentence,
		shortDigest
	} from '#lib/format.js';
	import { REPOSITORIES } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { Tags } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let repository = $derived(data.repository);
	let tags = $derived(data.tags.tags);
	let next = $derived(data.tags.next);
	let loading = $state(false);
	let failed = $state<string | null>(null);

	let path = $derived(`/repositories/${repository.name}`);
	let pushing = $derived(repository.permissions.includes('push'));

	async function more() {
		if (next === null) {
			return;
		}
		loading = true;
		failed = null;
		const query = new URLSearchParams({ sort: data.sort, after: next });
		try {
			const page = await api<Tags>(
				fetch,
				`/api/v1/repositories/${repository.name}/-/tags?${query}`
			);
			tags = [...tags, ...page.tags];
			next = page.next;
		} catch (err) {
			failed = err instanceof Error ? err.message : String(err);
		} finally {
			loading = false;
		}
	}
</script>

<svelte:head>
	<title>{titleOf(repository.name, REPOSITORIES)}</title>
</svelte:head>

<Crumbs crumbs={crumbsOf(repository)} />
<div class="title">
	<h1>{repository.name}</h1>
	{#if repository.visibility === 'public'}<span class="chip">public</span>{/if}
</div>
<p class="muted summary">
	{repository.tags === 1 ? '1 tag' : `${repository.tags} tags`} · last push
	<Time at={repository.last_push_at} /> · in namespace
	{#if repository.namespace_id === null}
		<span class="mono">{repository.namespace || '(root)'}</span>
	{:else}
		<a class="mono" href={`/namespaces/${repository.namespace_id}`}>
			{repository.namespace || '(root)'}
		</a>
	{/if}
	· you may {repository.permissions.join(', ')}
	{#if data.viewer}
		· <a href={activityPath({ type: '', repository: repository.name })}>activity</a>
	{/if}
</p>

{#if tags.length === 0}
	<div class="empty">
		<p>This repository has no tags.</p>
		{#if pushing}
			<Command command={`docker push ${repository.registry}/${repository.name}:latest`} />
		{/if}
	</div>
{:else}
	<div class="tags-head">
		<h2>Tags</h2>
		<nav class="sort" aria-label="Order of the tags">
			<a href={path} aria-current={data.sort === 'pushed' ? 'page' : undefined}>Newest first</a>
			<a href={`${path}?sort=name`} aria-current={data.sort === 'name' ? 'page' : undefined}>
				By name
			</a>
		</nav>
	</div>
	<div class="scroll">
		<table class="table">
			<thead>
				<tr>
					<th>Tag</th>
					<th>Kind</th>
					<th class="wide">Digest</th>
					<th class="number">Size</th>
					<th>Pushed</th>
					<th><span class="offscreen">Pull</span></th>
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
						<td class="tag">
							<a href={`${path}/-/manifests/${tag.name}`}>{tag.name}</a>
						</td>
						<td>
							<div class="chips">
								<span class="chip" class:strong={kind !== 'image' && kind !== 'index'}>{kind}</span>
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
						<td class="wide mono">
							<a href={`${path}/-/manifests/${tag.digest}`} title={tag.digest}>
								{shortDigest(tag.digest)}
							</a>
						</td>
						<td class="number">{formatSize(tag.blob_size)}</td>
						<td class="muted when"><Time at={tag.pushed_at} /></td>
						<td><Copy text={pull} label="Copy pull" what={`command of ${tag.name}`} /></td>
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
	.title {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0.6rem;
	}

	.summary {
		margin-top: 0.4rem;
	}

	.tags-head {
		display: flex;
		align-items: baseline;
		justify-content: space-between;
		gap: 1rem;
	}

	.sort {
		display: flex;
		gap: 1rem;
		font-size: 0.9rem;
	}

	.sort a[aria-current='page'] {
		color: var(--text);
		font-weight: 600;
	}

	.tag {
		font-weight: 500;
		overflow-wrap: anywhere;
	}

	.when {
		white-space: nowrap;
	}
</style>
