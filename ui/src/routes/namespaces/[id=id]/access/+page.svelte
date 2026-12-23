<script lang="ts">
	import GrantsEditor from '#lib/components/GrantsEditor.svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();
</script>

{#if data.viewer}
	<section>
		<GrantsEditor
			namespace={data.namespace}
			grants={data.grants}
			principals={data.principals}
			viewer={data.viewer}
		/>
	</section>
{/if}
