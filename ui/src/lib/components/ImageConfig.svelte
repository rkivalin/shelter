<script lang="ts">
	import Name from '#lib/components/Name.svelte';
	import { readImageConfig } from '#lib/document.js';
	import { formatTime, platformName } from '#lib/format.js';

	let { value }: { value: unknown } = $props();

	let config = $derived(readImageConfig(value));
	let platform = $derived(platformName(config.platform));
	let labels = $derived(Object.entries(config.labels));
	let steps = $derived(config.history.filter((step) => step.createdBy !== null));
</script>

<dl class="facts">
	{#if platform}
		<dt>Platform</dt>
		<dd class="mono">{platform}</dd>
	{/if}
	{#if config.created}
		<dt>Built</dt>
		<dd>{formatTime(config.created)}</dd>
	{/if}
	{#if config.author}
		<dt>Author</dt>
		<dd>{config.author}</dd>
	{/if}
	{#if config.entrypoint.length > 0}
		<dt>Entrypoint</dt>
		<dd class="mono">{JSON.stringify(config.entrypoint)}</dd>
	{/if}
	{#if config.cmd.length > 0}
		<dt>Command</dt>
		<dd class="mono">{JSON.stringify(config.cmd)}</dd>
	{/if}
	{#if config.user}
		<dt>User</dt>
		<dd class="mono">{config.user}</dd>
	{/if}
	{#if config.workingDir}
		<dt>Working directory</dt>
		<dd class="mono">{config.workingDir}</dd>
	{/if}
	{#if config.exposedPorts.length > 0}
		<dt>Ports</dt>
		<dd class="mono">{config.exposedPorts.join(', ')}</dd>
	{/if}
	{#if config.env.length > 0}
		<dt>Environment</dt>
		<dd>
			<ul class="plain mono">
				{#each config.env as variable, index (index)}
					<li>{variable}</li>
				{/each}
			</ul>
		</dd>
	{/if}
</dl>

{#if labels.length > 0}
	<h3>Labels</h3>
	<dl class="facts long">
		{#each labels as [key, label] (key)}
			<dt class="mono"><Name name={key} /></dt>
			<dd>{label}</dd>
		{/each}
	</dl>
{/if}

{#if steps.length > 0}
	<details>
		<summary>History: {steps.length === 1 ? '1 step' : `${steps.length} steps`}</summary>
		<ol class="history mono">
			{#each steps as step, index (index)}
				<li class:empty-layer={step.emptyLayer}>{step.createdBy}</li>
			{/each}
		</ol>
	</details>
{/if}

<style>
	.plain {
		list-style: none;
		margin: 0;
		padding: 0;
	}

	.plain li {
		overflow-wrap: anywhere;
	}

	.history {
		margin: 0;
		padding-left: 2.5rem;
		font-size: 0.85rem;
	}

	.history li {
		padding: 0.2rem 0;
		white-space: pre-wrap;
		overflow-wrap: anywhere;
	}

	.empty-layer {
		color: var(--muted);
	}
</style>
