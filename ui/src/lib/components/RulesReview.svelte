<script lang="ts">
	import Dialog from '#lib/components/Dialog.svelte';
	import Time from '#lib/components/Time.svelte';
	import Words from '#lib/components/Words.svelte';
	import type { Done } from '#lib/dialogs.svelte.js';
	import { namespaceNamed } from '#lib/phrase.js';
	import type { DryRun, Rules } from '#lib/types.js';

	let {
		prefix,
		rules,
		deletes,
		save
	}: {
		/** The prefix of the namespace. */
		prefix: string;
		rules: Rules;
		/** What the dry run of `rules` answered. */
		deletes: DryRun;
		/** Saves `rules`. Without it the dialog only shows what they delete. */
		save?: () => Promise<Done>;
	} = $props();

	const id = $props.id();

	let where = $derived(namespaceNamed(prefix));
	let unlisted = $derived(deletes.total - deletes.tags.length);

	const tags = (count: number) => (count === 1 ? 'tag' : 'tags');
</script>

<Dialog
	title={save ? ['Save the rules of ', where, '?'] : ['What the rules of ', where, ' delete now']}
	action={save && 'Save rules'}
	danger={deletes.total > 0}
	broad={deletes.total > 0}
	described={`${id}-text ${id}-untagged`}
	submit={save}
>
	<div id={`${id}-text`}>
		{#if deletes.total > 0}
			<p>
				At the next pass, within the hour, these rules delete <strong>
					{deletes.total}
					{tags(deletes.total)}
				</strong>, with the manifests that nothing else names.
				<strong>This can't be undone.</strong>
			</p>
		{:else if rules.keep === undefined}
			<p>Every tag stays.</p>
		{:else}
			<p>
				These rules delete no tag now. They apply every hour: a tag that no rule keeps later is
				deleted then, and that can't be undone.
			</p>
		{/if}
	</div>
	{#if deletes.total > 0}
		<!-- The keyboard scrolls what has the focus. -->
		<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
		<div class="list" tabindex="0" role="group" aria-label="Tags that the rules delete">
			<ul>
				{#each deletes.tags as tag (`${tag.repository}:${tag.tag}`)}
					<li>
						<Words phrase={[{ name: `${tag.repository}:${tag.tag}`, code: true }]} />
						<span class="muted">pushed <Time at={tag.pushed_at} /></span>
					</li>
				{/each}
			</ul>
		</div>
		{#if unlisted > 0}
			<p class="hint">And {unlisted} more {tags(unlisted)}, which the list leaves out.</p>
		{/if}
	{/if}
	{#if rules.delete_untagged_after !== undefined}
		<p class="hint" id={`${id}-untagged`}>
			Manifests that have been untagged for more than {rules.delete_untagged_after} go as well. How many
			isn't known here.
		</p>
	{/if}
</Dialog>

<style>
	p {
		margin: 0 0 0.75rem;
	}

	.list {
		max-height: min(17rem, 45dvh);
		overflow-y: auto;
		margin-bottom: 0.75rem;
		border: 1px solid var(--border);
		border-radius: var(--radius);
	}

	ul {
		margin: 0;
		padding: 0;
		list-style: none;
	}

	li {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		justify-content: space-between;
		gap: 0 1rem;
		padding: 0.4rem 0.75rem;
	}

	li + li {
		border-top: 1px solid var(--border);
	}

	.muted {
		font-size: 0.9rem;
	}
</style>
