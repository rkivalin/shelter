<script lang="ts">
	import { untrack } from 'svelte';
	import { api } from '#lib/api.js';
	import Problem from '#lib/components/Problem.svelte';
	import Time from '#lib/components/Time.svelte';
	import { focusPlace, placeOf } from '#lib/focus.js';
	import { shortDigest } from '#lib/format.js';
	import { namespaceNamed } from '#lib/phrase.js';
	import { draftOf, newRule, rulesOf, sameRules, UNTAGGED_AFTER } from '#lib/retention.js';
	import { status } from '#lib/status.svelte.js';
	import type { DryRun, Namespace, Rules } from '#lib/types.js';

	let { namespace, rules }: { namespace: Namespace; rules: Rules } = $props();

	let base = $derived(`/api/v1/namespaces/${namespace.id}/retention`);

	// The editor owns the rules from here on, and its page makes a new one
	// for another namespace.
	let stored = $state(untrack(() => rules));
	let draft = $state(untrack(() => draftOf(rules)));

	let current = $derived(rulesOf(draft));
	let changed = $derived(!sameRules(current, stored));
	let empty = $derived(draft.keepSome && draft.keep.length === 0);

	let working = $state<'save' | 'preview' | null>(null);
	let failed = $state<unknown>(null);
	let preview = $state<{ rules: string; result: DryRun } | null>(null);
	let previewStale = $derived(preview !== null && preview.rules !== JSON.stringify(current));

	function keepSome(on: boolean) {
		draft.keepSome = on;
		if (on && draft.keep.length === 0) {
			draft.keep.push(newRule());
		}
	}

	function deleteUntagged(on: boolean) {
		draft.deleteUntagged = on;
		if (on && draft.untaggedAfter.trim() === '') {
			draft.untaggedAfter = UNTAGGED_AFTER;
		}
	}

	async function save(event: SubmitEvent) {
		event.preventDefault();
		const place = placeOf(event.submitter as HTMLButtonElement);
		working = 'save';
		failed = null;
		status.clear();
		try {
			stored = await api<Rules>(fetch, base, { method: 'PUT', body: JSON.stringify(current) });
			draft = draftOf(stored);
			status.say(['Saved the rules of ', namespaceNamed(namespace.prefix)]);
		} catch (err) {
			failed = err;
		} finally {
			working = null;
			await focusPlace(place);
		}
	}

	async function dryRun(button: HTMLButtonElement) {
		const place = placeOf(button);
		working = 'preview';
		failed = null;
		const asked = JSON.stringify(current);
		try {
			const result = await api<DryRun>(fetch, `${base}/dry-run`, { method: 'POST', body: asked });
			preview = { rules: asked, result };
		} catch (err) {
			failed = err;
		} finally {
			working = null;
			await focusPlace(place);
		}
	}

	function undo() {
		draft = draftOf(stored);
		failed = null;
	}
</script>

<p class="hint intro">
	Every hour, shelter deletes the tags of this namespace's repositories that no rule keeps, and the
	manifests that have been untagged for longer than you allow. Garbage collection then reclaims the
	blobs that they alone used. A namespace inside this one has rules of its own.
</p>

<form onsubmit={save}>
	<fieldset>
		<legend>Tags</legend>
		<div class="choices">
			<label class="check">
				<input
					type="radio"
					name="keep"
					checked={!draft.keepSome}
					onchange={() => keepSome(false)}
				/>
				Keep every tag
			</label>
			<label class="check">
				<input type="radio" name="keep" checked={draft.keepSome} onchange={() => keepSome(true)} />
				Keep only the tags that a rule keeps
			</label>
		</div>

		{#if draft.keepSome}
			<div class="scroll">
				<table class="table rules">
					<thead>
						<tr>
							<th>Pattern</th>
							<th>Most recent</th>
							<th>Younger than</th>
							<th><span class="offscreen">Remove</span></th>
						</tr>
					</thead>
					<tbody>
						{#each draft.keep as rule, index (rule)}
							<tr>
								<td class="pattern">
									<input
										class="mono"
										bind:value={rule.pattern}
										placeholder="^latest$"
										aria-label={`Pattern of rule ${index + 1}`}
										autocomplete="off"
										spellcheck="false"
									/>
								</td>
								<td class="count">
									<input
										type="number"
										min="1"
										step="1"
										bind:value={rule.mostRecent}
										placeholder="all"
										aria-label={`Most recent tags that rule ${index + 1} keeps`}
									/>
								</td>
								<td class="age">
									<input
										class="mono"
										bind:value={rule.youngerThan}
										placeholder="any age"
										aria-label={`Age up to which rule ${index + 1} keeps a tag`}
										autocomplete="off"
										spellcheck="false"
									/>
								</td>
								<td>
									<button
										type="button"
										class="button"
										onclick={() => draft.keep.splice(index, 1)}
										aria-label={`Remove rule ${index + 1}`}
									>
										Remove
									</button>
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
			<button type="button" class="button add" onclick={() => draft.keep.push(newRule())}>
				Add a rule
			</button>
			{#if empty}
				<p class="hint">Without a rule no tag would stay. Add one, or keep every tag.</p>
			{/if}
			<p class="hint">
				A tag stays if a rule keeps it: if the rule's pattern matches it and it meets each condition
				that the rule sets. A pattern is a regular expression that matches anywhere in a tag, so
				anchor it, as in <code>^v\d+</code>; <code>\d</code> and <code>\w</code> match ASCII only.
				Most recent counts the tags that the pattern matches, last pushed first. Ages are spelled
				like <code>90m</code>, <code>6h</code> or <code>180d</code>, and count from the tag's last
				push.
			</p>
		{/if}
	</fieldset>

	<fieldset>
		<legend>Untagged manifests</legend>
		<div class="untagged">
			<label class="check">
				<input
					type="checkbox"
					checked={draft.deleteUntagged}
					onchange={(event) => deleteUntagged(event.currentTarget.checked)}
				/>
				Delete a manifest that no tag names
			</label>
			<label class="check">
				when its last push is more than
				<input
					class="mono after"
					bind:value={draft.untaggedAfter}
					disabled={!draft.deleteUntagged}
					aria-label="Age at which an untagged manifest is deleted"
					autocomplete="off"
					spellcheck="false"
				/>
				ago
			</label>
		</div>
		<p class="hint">
			A manifest that an index of its repository lists stays, and so does a signature or another
			referrer while its subject does.
		</p>
	</fieldset>

	<div class="actions">
		<button class="button primary" type="submit" disabled={!changed || empty || working !== null}>
			{working === 'save' ? 'Saving…' : 'Save rules'}
		</button>
		<button
			type="button"
			class="button"
			onclick={(event) => dryRun(event.currentTarget)}
			disabled={empty || working !== null}
		>
			{working === 'preview' ? 'Looking…' : 'Show what they would delete'}
		</button>
		{#if changed}
			<button type="button" class="link" onclick={undo} disabled={working !== null}>
				Undo changes
			</button>
			<span class="muted">Not saved</span>
		{/if}
	</div>
	{#if failed}<Problem error={failed} />{/if}
</form>

{#if preview}
	{@const result = preview.result}
	<div class="preview" class:stale={previewStale}>
		<h3>What the rules would delete now</h3>
		{#if previewStale}
			<p class="hint">This is for the rules as they were before your last change.</p>
		{/if}
		{#if result.total === 0}
			<p>They would delete no tag.</p>
		{:else}
			<p>
				They would delete {result.total === 1 ? '1 tag' : `${result.total} tags`}{result.total >
				result.tags.length
					? `, of which these are the first ${result.tags.length}`
					: ''}. The manifests that would go with them aren't listed.
			</p>
			<div class="scroll">
				<table class="table">
					<thead>
						<tr>
							<th>Repository</th>
							<th>Tag</th>
							<th class="wide">Digest</th>
							<th>Pushed</th>
						</tr>
					</thead>
					<tbody>
						{#each result.tags as tag (`${tag.repository}:${tag.tag}`)}
							{@const path = `/repositories/${tag.repository}`}
							<tr>
								<td><a href={path}>{tag.repository}</a></td>
								<td class="tag"><a href={`${path}/-/manifests/${tag.tag}`}>{tag.tag}</a></td>
								<td class="wide mono">
									<a href={`${path}/-/manifests/${tag.digest}`} title={tag.digest}>
										{shortDigest(tag.digest)}
									</a>
								</td>
								<td class="muted"><Time at={tag.pushed_at} /></td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		{/if}
	</div>
{/if}

<style>
	.intro {
		max-width: 48rem;
	}

	fieldset {
		margin-top: 1.25rem;
	}

	.choices {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
	}

	.rules {
		margin-top: 0.5rem;
	}

	.rules td {
		vertical-align: middle;
	}

	.pattern {
		min-width: 12rem;
	}

	.count {
		width: 8rem;
	}

	.age {
		width: 9rem;
	}

	.add {
		margin-top: 0.75rem;
	}

	.untagged {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0 0.5rem;
	}

	.after {
		width: 6rem;
	}

	.hint {
		max-width: 48rem;
	}

	.preview {
		margin-top: 1.5rem;
	}

	.stale {
		opacity: 0.7;
	}

	.preview .scroll {
		max-height: 30rem;
		overflow-y: auto;
	}

	.preview th {
		position: sticky;
		top: 0;
		background: var(--background);
	}

	.tag {
		overflow-wrap: anywhere;
	}
</style>
