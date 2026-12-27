<script lang="ts">
	import { api } from '#lib/api.js';
	import { ask } from '#lib/ask.js';
	import ChartConfig from '#lib/components/ChartConfig.svelte';
	import Command from '#lib/components/Command.svelte';
	import Copy from '#lib/components/Copy.svelte';
	import Crumbs from '#lib/components/Crumbs.svelte';
	import ImageConfig from '#lib/components/ImageConfig.svelte';
	import Json from '#lib/components/Json.svelte';
	import Name from '#lib/components/Name.svelte';
	import Time from '#lib/components/Time.svelte';
	import { crumbsOf } from '#lib/crumbs.js';
	import { attestationOf } from '#lib/document.js';
	import {
		formatAge,
		formatDay,
		formatSize,
		formatTime,
		isIndex,
		kindOf,
		layerFormat,
		platformName,
		pullCommands,
		referrerLabel,
		sentence,
		shortDigest
	} from '#lib/format.js';
	import { afterDeleting, wentWith } from '#lib/manifests.js';
	import { coded } from '#lib/phrase.js';
	import { REPOSITORIES } from '#lib/sections.js';
	import { titleOf } from '#lib/title.js';
	import type { Deleted } from '#lib/types.js';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	let repository = $derived(data.repository);
	let manifest = $derived(data.manifest);
	let document = $derived(data.document);
	let path = $derived(`/repositories/${repository.name}`);
	let reference = $derived(data.tag === null ? `@${shortDigest(manifest.digest)}` : `:${data.tag}`);
	let kind = $derived(kindOf(manifest.media_type, manifest.artifact_type));
	/** Whether the age of the push is the day it was on, which the time to the second has too. */
	let aged = $derived(formatAge(manifest.pushed_at) === formatDay(manifest.pushed_at));
	let index = $derived(isIndex(manifest.media_type));
	let commands = $derived(
		pullCommands(
			repository.registry,
			repository.name,
			{
				mediaType: manifest.media_type,
				artifactType: manifest.artifact_type,
				digest: manifest.digest
			},
			data.tag
		)
	);
	let listed = $derived(
		document.manifests.map((entry) => ({
			entry,
			child: manifest.children.find((child) => child.digest === entry.digest) ?? null,
			platform: platformName(entry.platform),
			attests: attestationOf(entry)
		}))
	);
	let layersSize = $derived(document.layers.reduce((sum, layer) => sum + (layer.size ?? 0), 0));
	let annotations = $derived(Object.entries(document.annotations));

	function askDelete(button: HTMLButtonElement) {
		const { digest } = manifest;
		const which = [coded(shortDigest(digest)), ' from ', coded(repository.name)];
		const base = path;
		ask(button, {
			title: ['Delete the manifest ', ...which, '?'],
			text: afterDeleting(manifest),
			action: 'Delete manifest',
			danger: true,
			async run() {
				// By a tag it would delete the tag alone.
				const deleted = await api<Deleted>(fetch, `/api/v1${base}/-/manifests/${digest}`, {
					method: 'DELETE'
				});
				const others = wentWith(deleted.tags, deleted.manifests - 1, 'other manifest');
				return { said: ['Deleted the manifest ', ...which, others], path: base };
			}
		});
	}
</script>

<svelte:head>
	<title>{titleOf(`${repository.name}${reference}`, REPOSITORIES)}</title>
</svelte:head>

<Crumbs crumbs={[...crumbsOf(repository), { name: repository.name, href: path }]} />
<div class="title">
	<h1>
		<Name name={repository.name} />{#if data.tag === null}<wbr /><span class="muted">
				@{shortDigest(manifest.digest)}
			</span>{:else}<span class="muted">:</span><wbr /><Name name={data.tag} />{/if}
	</h1>
	<span class="chip strong">{kind}</span>
	{#if repository.permissions.includes('delete')}
		<button
			type="button"
			class="button danger delete"
			onclick={(event) => askDelete(event.currentTarget)}
		>
			Delete manifest
		</button>
	{/if}
</div>

<section>
	<h2>Pull</h2>
	{#each commands as command (command)}
		<Command {command} />
	{/each}
</section>

<section>
	<h2>Details</h2>
	<dl class="facts">
		<dt>Digest</dt>
		<dd class="digest">
			<span class="mono">{manifest.digest}</span>
			<Copy text={manifest.digest} what="the digest" />
		</dd>
		<dt>Pushed</dt>
		<dd>
			{#if aged}
				{formatTime(manifest.pushed_at)}
			{:else}
				<Time at={manifest.pushed_at} />
				<span class="muted">({formatTime(manifest.pushed_at)})</span>
			{/if}
		</dd>
		<dt>Size</dt>
		<dd>
			{formatSize(manifest.blob_size)}
			<span class="muted">
				{index ? 'in the blobs of its manifests in this repository' : 'in its blobs'}
			</span>
		</dd>
		<dt>Media type</dt>
		<dd class="mono">{manifest.media_type}</dd>
		{#if manifest.artifact_type && kind !== 'image'}
			<dt>Artifact type</dt>
			<dd class="mono">{manifest.artifact_type}</dd>
		{/if}
		{#if manifest.subject}
			<dt>Refers to</dt>
			<dd class="mono">
				<a href={`${path}/-/manifests/${manifest.subject}`}>{manifest.subject}</a>
			</dd>
		{/if}
		{#if manifest.tags.length > 0}
			<dt>Tags</dt>
			<dd class="chips">
				{#each manifest.tags as tag (tag)}
					<a class="chip" href={`${path}/-/manifests/${tag}`}>{tag}</a>
				{/each}
			</dd>
		{/if}
		{#if manifest.indexes.length > 0}
			<dt>Listed in</dt>
			<dd class="chips mono">
				{#each manifest.indexes as listing (listing)}
					<a href={`${path}/-/manifests/${listing}`} title={listing}>{shortDigest(listing)}</a>
				{/each}
			</dd>
		{/if}
	</dl>
</section>

{#if index}
	<section>
		<h2>Manifests</h2>
		<div class="scroll">
			<table class="table blocks">
				<thead>
					<tr>
						<th>Platform</th>
						<th>Kind</th>
						<th>Digest</th>
						<th class="number">Size</th>
					</tr>
				</thead>
				<tbody>
					{#each listed as { entry, child, platform, attests }, position (position)}
						<tr>
							<td class="key">
								{#if attests === ''}
									attestation
								{:else if attests !== null}
									attestation of
									<a class="mono among" href={`${path}/-/manifests/${attests}`} title={attests}>
										{shortDigest(attests)}
									</a>
								{:else}
									<span class="mono">{platform ?? '—'}</span>
								{/if}
							</td>
							<td data-label="Kind">
								<span class="chip">
									{attests === null
										? kindOf(entry.mediaType ?? child?.media_type ?? '', entry.artifactType)
										: 'attestation'}
								</span>
							</td>
							<td data-label="Digest">
								{#if child}
									<a class="mono" href={`${path}/-/manifests/${entry.digest}`} title={entry.digest}>
										{shortDigest(entry.digest)}
									</a>
								{:else}
									<span class="mono" title={entry.digest}>{shortDigest(entry.digest)}</span>
								{/if}
							</td>
							<td class="number" data-label="Size">
								{#if child}
									{formatSize(child.blob_size)}
								{:else}
									<span class="muted">not in this repository</span>
								{/if}
							</td>
						</tr>
					{:else}
						<tr><td colspan="4" class="muted">The index lists no manifest.</td></tr>
					{/each}
				</tbody>
			</table>
		</div>
		{#if listed.some(({ child }) => child === null)}
			<p class="hint">
				The JSON at the end of the page has the whole digest of a manifest that isn't in this
				repository.
			</p>
		{/if}
	</section>
{:else}
	{#if data.config !== null}
		<section>
			<h2>{kind === 'Helm chart' ? 'Chart' : kind === 'image' ? 'Image' : 'Config'}</h2>
			{#await data.config}
				<p class="muted">Loading the config…</p>
			{:then config}
				{#if 'missing' in config}
					<p class="muted">{sentence(config.missing)}</p>
				{:else if kind === 'image'}
					<ImageConfig value={config.value} />
				{:else if kind === 'Helm chart'}
					<ChartConfig value={config.value} />
				{:else}
					<Json value={config.value} label="The config" />
				{/if}
			{/await}
		</section>
	{/if}

	<section>
		<h2>
			{document.layers.length === 1 ? '1 layer' : `${document.layers.length} layers`}
			<span class="muted total">{formatSize(layersSize)}</span>
		</h2>
		{#if document.layers.length > 0}
			<div class="scroll">
				<table class="table blocks">
					<thead>
						<tr>
							<th>Layer</th>
							<th>Digest</th>
							<th>Format</th>
							<th class="number">Size</th>
						</tr>
					</thead>
					<tbody>
						{#each document.layers as layer, position (position)}
							<tr>
								<td class="key position">{position + 1}</td>
								<td data-label="Digest">
									<span class="mono" title={layer.digest}>{shortDigest(layer.digest)}</span>
								</td>
								<td class="format muted" data-label="Format">
									<span class="mono" title={layer.mediaType}>
										<Name name={layerFormat(layer.mediaType)} />
									</span>
								</td>
								<td class="number" data-label="Size">
									{layer.size === null ? '—' : formatSize(layer.size)}
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
			<p class="hint">
				The JSON at the end of the page has the whole digest and the media type of each layer.
			</p>
		{/if}
	</section>
{/if}

{#if annotations.length > 0}
	<section>
		<h2>Annotations</h2>
		<dl class="facts long">
			{#each annotations as [key, annotation] (key)}
				<dt class="mono"><Name name={key} /></dt>
				<dd>{annotation}</dd>
			{/each}
		</dl>
	</section>
{/if}

<section>
	<h2>Referrers</h2>
	{#if manifest.referrers.length === 0}
		<p class="muted">Nothing in this repository refers to this manifest.</p>
	{:else}
		<div class="scroll">
			<table class="table blocks">
				<thead>
					<tr>
						<th>Kind</th>
						<th>Digest</th>
						<th class="number">Size</th>
						<th>Pushed</th>
					</tr>
				</thead>
				<tbody>
					{#each manifest.referrers as referrer (referrer.digest)}
						<tr>
							<td class="key">
								<span class="chip" title={referrer.artifact_type ?? referrer.media_type}>
									{referrerLabel(referrer.artifact_type, 1)}
								</span>
								{#if referrer.annotations}
									{#each Object.entries(referrer.annotations).slice(0, 3) as [key, annotation] (key)}
										<div class="annotation muted">
											<span class="mono">{key}</span>: {annotation}
										</div>
									{/each}
								{/if}
							</td>
							<td data-label="Digest">
								<a
									class="mono"
									href={`${path}/-/manifests/${referrer.digest}`}
									title={referrer.digest}
								>
									{shortDigest(referrer.digest)}
								</a>
							</td>
							<td class="number" data-label="Size">{formatSize(referrer.size)}</td>
							<td class="date muted" data-label="Pushed"><Time at={referrer.pushed_at} /></td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
</section>

<section>
	<details>
		<summary>The manifest as JSON ({formatSize(manifest.size)})</summary>
		<Json value={manifest.manifest} label="The manifest" />
	</details>
</section>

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

	.delete {
		margin-left: auto;
		padding: 0.2rem 0.7rem;
		font-size: 0.93rem;
	}

	.among {
		text-decoration: underline;
	}

	section {
		margin-top: 0.5rem;
	}

	.digest {
		display: flex;
		align-items: center;
		gap: 0.5rem;
		flex-wrap: wrap;
	}

	.digest .mono {
		overflow-wrap: anywhere;
	}

	.total {
		font-weight: 400;
		font-size: 0.9rem;
		margin-left: 0.4rem;
	}

	.format {
		overflow-wrap: anywhere;
	}

	.date {
		white-space: nowrap;
	}

	@media (max-width: 640px) {
		.delete {
			margin: 0.3rem 0;
		}

		.position::before {
			content: 'Layer ';
		}
	}

	.annotation {
		font-size: 0.8rem;
		margin-top: 0.2rem;
		overflow-wrap: anywhere;
	}
</style>
