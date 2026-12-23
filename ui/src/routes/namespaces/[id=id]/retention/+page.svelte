<script lang="ts">
	import RetentionEditor from '#lib/components/RetentionEditor.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

<section>
	<h2>Retention rules</h2>
	<RetentionEditor namespace={data.namespace} rules={data.rules} />
</section>

<style>
	h2 {
		margin-top: 1.4rem;
	}
</style>
