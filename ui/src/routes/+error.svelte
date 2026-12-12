<script lang="ts">
	import { page } from '$app/state';
	import { signInPath } from '#lib/api.js';
	import { sentence } from '#lib/format.js';
</script>

<svelte:head>
	<title>{page.status} · shelter</title>
</svelte:head>

<h1>{page.status === 404 ? 'Not found' : 'Something went wrong'}</h1>
<p class="muted">
	{sentence(page.error?.message ?? 'the page could not be shown')}
	{#if page.status === 404}
		It may not exist, or you may not be allowed to see it.
	{/if}
</p>
{#if page.status === 404 && page.data.viewer === null}
	<p><a href={signInPath(page.url)}>Sign in</a> to see what you may pull.</p>
{/if}
<p><a href="/">All repositories</a></p>
