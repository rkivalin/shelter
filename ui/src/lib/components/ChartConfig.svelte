<script lang="ts">
	import { readChartConfig } from '#lib/document.js';

	let { value }: { value: unknown } = $props();

	let chart = $derived(readChartConfig(value));
</script>

<dl class="facts">
	{#if chart.name}
		<dt>Chart</dt>
		<dd>{chart.name}</dd>
	{/if}
	{#if chart.version}
		<dt>Version</dt>
		<dd class="mono">{chart.version}</dd>
	{/if}
	{#if chart.appVersion}
		<dt>App version</dt>
		<dd class="mono">{chart.appVersion}</dd>
	{/if}
	{#if chart.type}
		<dt>Type</dt>
		<dd>{chart.type}</dd>
	{/if}
	{#if chart.description}
		<dt>Description</dt>
		<dd>{chart.description}</dd>
	{/if}
	{#if chart.home}
		<dt>Home</dt>
		<dd>{chart.home}</dd>
	{/if}
	{#if chart.keywords.length > 0}
		<dt>Keywords</dt>
		<dd>{chart.keywords.join(', ')}</dd>
	{/if}
</dl>
