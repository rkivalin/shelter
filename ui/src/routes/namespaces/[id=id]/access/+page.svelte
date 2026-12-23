<script lang="ts">
	import GrantsEditor from '#lib/components/GrantsEditor.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

{#if data.viewer}
	<section>
		<h2>Grants</h2>
		<GrantsEditor
			namespace={data.namespace}
			grants={data.grants}
			principals={data.principals}
			viewer={data.viewer}
		/>
	</section>
{/if}

<style>
	h2 {
		margin-top: 1.4rem;
	}
</style>
