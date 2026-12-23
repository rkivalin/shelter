<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { api, ApiError } from '#lib/api.js';
	import Field from '#lib/components/Field.svelte';
	import Looking from '#lib/components/Looking.svelte';
	import Problem from '#lib/components/Problem.svelte';
	import RulesReview from '#lib/components/RulesReview.svelte';
	import Unsaved from '#lib/components/Unsaved.svelte';
	import { dialogs, type Done } from '#lib/dialogs.svelte.js';
	import { focusPlace, focusWrong, placeOf } from '#lib/focus.js';
	import { namespaceNamed } from '#lib/phrase.js';
	import {
		canDelete,
		check,
		draftOf,
		errorsOf,
		fieldsIn,
		isChanged,
		keyOf,
		LABELS,
		newRule,
		rulesOf,
		UNTAGGED_AFTER,
		without,
		type Errors,
		type RuleDraft,
		type RuleField
	} from '#lib/retention.js';
	import { status } from '#lib/status.svelte.js';
	import type { DryRun, Namespace, Rules } from '#lib/types.js';

	let { namespace, rules }: { namespace: Namespace; rules: Rules } = $props();

	const id = $props.id();

	let base = $derived(`/api/v1/namespaces/${namespace.id}/retention`);

	// The editor owns the rules from here on, and its page makes a new one
	// for another namespace.
	let stored = $state.raw(untrack(() => rules));
	let draft = $state(untrack(() => draftOf(rules)));

	let changed = $derived(isChanged(draft, stored));
	let errors = $state.raw<Errors>({});
	let wrongList = $derived(check(draft).keep ?? errors.keep);

	/** The dry run that is on its way. */
	let looking = $state.raw<AbortController | null>(null);
	let failed = $state.raw<{ err: unknown; saving: boolean } | null>(null);

	let form: HTMLFormElement;
	let adder = $state<HTMLButtonElement>();

	// An edit ends the dry run that is on its way, and so does leaving the page.
	$effect(() => {
		JSON.stringify(draft);
		return () => {
			looking?.abort();
			looking = null;
		};
	});

	function wrong(key: string): [string] | null {
		return key in errors ? [errors[key]] : null;
	}

	function edited(key: string) {
		if (key in errors) {
			const { [key]: _, ...others } = errors;
			errors = others;
		}
	}

	function keepSome(on: boolean) {
		draft.keepSome = on;
		errors = Object.fromEntries(Object.entries(errors).filter(([key]) => key === 'untaggedAfter'));
		if (on && draft.keep.length === 0) {
			draft.keep.push(newRule());
		}
	}

	function deleteUntagged(on: boolean) {
		draft.deleteUntagged = on;
		edited('untaggedAfter');
		if (on && draft.untaggedAfter.trim() === '') {
			draft.untaggedAfter = UNTAGGED_AFTER;
		}
	}

	function firstField(index: number): HTMLElement | null {
		return form.querySelectorAll('.rules tbody tr')[index]?.querySelector('input') ?? null;
	}

	async function add() {
		edited('keep');
		draft.keep.push(newRule());
		await tick();
		firstField(draft.keep.length - 1)?.focus();
	}

	async function remove(rule: RuleDraft, index: number) {
		errors = without(errors, rule);
		draft.keep.splice(index, 1);
		await tick();
		(firstField(index) ?? adder)?.focus();
	}

	function reset() {
		draft = draftOf(stored);
		errors = {};
		failed = null;
	}

	async function discard(button: HTMLButtonElement) {
		const place = placeOf(button);
		reset();
		await focusPlace(place);
		status.say(['Discarded the changes to the rules']);
	}

	/**
	 * Opens the dialog that shows what `asked` delete, which gives the focus
	 * back to `control`, or shows what is wrong with them, with what the page
	 * `found` wrong itself. An edit while the API looks calls the dialog off,
	 * and so does leaving the page.
	 */
	async function look(
		control: HTMLElement,
		asked: Rules,
		found: Errors,
		save?: () => Promise<Done>
	) {
		const own = new AbortController();
		const isOver = () => looking !== own || dialogs.opened !== null;
		looking = own;
		status.clear();
		try {
			const deletes = await api<DryRun>(fetch, `${base}/dry-run`, {
				method: 'POST',
				body: JSON.stringify(asked),
				signal: own.signal
			});
			if (isOver()) {
				return;
			}
			errors = found;
			failed = null;
			if (Object.keys(found).length === 0) {
				dialogs.open(
					RulesReview,
					{ prefix: namespace.prefix, rules: asked, deletes, save },
					control
				);
			}
		} catch (err) {
			if (isOver()) {
				return;
			}
			errors = { ...(err instanceof ApiError ? errorsOf(draft, err.errors) : {}), ...found };
			failed = Object.keys(errors).length === 0 ? { err, saving: save !== undefined } : null;
		} finally {
			if (looking === own) {
				looking = null;
			}
		}
		await focusWrong(form);
		if ('keep' in errors && !form.querySelector('.rules [aria-invalid="true"]')) {
			adder?.focus();
		}
	}

	async function review(event: SubmitEvent) {
		event.preventDefault();
		if (!changed || looking) {
			return;
		}
		// Enter in a field submits as well, and leaves the focus there.
		const focused = document.activeElement;
		const control = form.contains(focused) ? focused : event.submitter;
		const asked = rulesOf(draft);
		const path = base;
		const where = namespaceNamed(namespace.prefix);
		await look(control as HTMLElement, asked, check(draft), async () => {
			stored = await api<Rules>(fetch, path, { method: 'PUT', body: JSON.stringify(asked) });
			draft = draftOf(stored);
			return { said: ['Saved the rules of ', where] };
		});
	}

	async function show(button: HTMLButtonElement) {
		if (!looking) {
			await look(button, stored, {});
		}
	}
</script>

{#snippet field(
	rule: RuleDraft,
	index: number,
	name: RuleField,
	more: { placeholder: string; class?: string; inputmode?: 'numeric' }
)}
	<Field
		label={LABELS[name]}
		spoken={`of rule ${index + 1}`}
		layout="cell"
		wrong={wrong(keyOf(rule, name))}
	>
		{#snippet control(attributes)}
			<input
				{...attributes}
				{...more}
				bind:value={rule[name]}
				oninput={() => edited(keyOf(rule, name))}
				autocomplete="off"
				autocapitalize="none"
				spellcheck="false"
			/>
		{/snippet}
	</Field>
{/snippet}

<p class="hint intro">
	Every hour, shelter deletes the tags of this namespace's repositories that no rule keeps, and the
	manifests that have been untagged for longer than you allow. Garbage collection then reclaims the
	blobs that they alone used. A namespace inside this one has rules of its own.
</p>

<form novalidate onsubmit={review} bind:this={form}>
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
			{#if draft.keep.length > 0}
				<table class="table rules">
					<thead>
						<tr>
							<th>{LABELS.pattern}</th>
							<th class="count">{LABELS.mostRecent}</th>
							<th class="age">{LABELS.youngerThan}</th>
							<th><span class="offscreen">Remove</span></th>
						</tr>
					</thead>
					<tbody>
						{#each draft.keep as rule, index (rule.id)}
							<tr>
								<td>
									{@render field(rule, index, 'pattern', {
										class: 'mono',
										placeholder: '^latest$'
									})}
								</td>
								<td>
									{@render field(rule, index, 'mostRecent', {
										inputmode: 'numeric',
										placeholder: 'all'
									})}
								</td>
								<td>
									{@render field(rule, index, 'youngerThan', {
										class: 'mono',
										placeholder: 'any age'
									})}
								</td>
								<td class="do">
									<button
										type="button"
										class="button"
										onclick={() => remove(rule, index)}
										aria-label={`Remove rule ${index + 1}`}
									>
										Remove rule
									</button>
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			{/if}
			{#if wrongList}<p class="error" role="alert" id={`${id}-list`}>{wrongList}</p>{/if}
			<button
				type="button"
				class="button add"
				bind:this={adder}
				onclick={add}
				aria-describedby={wrongList ? `${id}-list` : undefined}
			>
				Add rule
			</button>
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
			<Field
				label="when its last push is more than"
				spoken="this long ago"
				layout="line"
				wrong={wrong('untaggedAfter')}
			>
				{#snippet control(attributes)}
					<input
						{...attributes}
						class="mono after"
						bind:value={draft.untaggedAfter}
						oninput={() => edited('untaggedAfter')}
						disabled={!draft.deleteUntagged}
						autocomplete="off"
						autocapitalize="none"
						spellcheck="false"
					/>
					ago
				{/snippet}
			</Field>
		</div>
		<p class="hint">
			A manifest that an index of its repository lists stays, and so does a signature or another
			referrer while its subject does.
		</p>
	</fieldset>

	{#if canDelete(stored)}
		<div class="now" class:away={changed}>
			<button
				type="button"
				class="button"
				onclick={(event) => show(event.currentTarget)}
				aria-disabled={looking !== null}
			>
				<Looking label="Show what they delete now" looking={looking !== null} />
			</button>
			<span class="offscreen" role="status">
				{looking && !changed ? 'Looking up what goes' : ''}
			</span>
			{#if failed && !failed.saving}<Problem error={failed.err} entered={false} />{/if}
		</div>
	{/if}

	{#if changed}
		<Unsaved
			wrong={fieldsIn(errors)}
			failed={failed?.saving ? failed.err : null}
			looking={looking !== null}
			action="Review and save"
			text="The changes to the retention rules aren't saved."
			ondiscard={discard}
			onleave={reset}
		/>
	{/if}
</form>

<style>
	.intro,
	.hint {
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
		vertical-align: top;
	}

	.count {
		width: 9rem;
	}

	.age {
		width: 13rem;
	}

	.do {
		width: 1%;
		padding-right: 0;
		white-space: nowrap;
	}

	.add {
		margin-top: 0.75rem;
	}

	.untagged {
		display: flex;
		flex-wrap: wrap;
		align-items: baseline;
		gap: 0 0.5rem;
	}

	.after {
		width: 6rem;
	}

	.now {
		margin-top: 1.25rem;
	}

	/* It keeps its place, so that nothing moves with the first change. */
	.away {
		visibility: hidden;
	}

	@media (max-width: 640px) {
		.rules,
		.rules tbody {
			display: block;
		}

		.rules thead {
			display: none;
		}

		.rules tr {
			display: block;
			padding: 0.4rem 0 0.75rem;
			border-top: 1px solid var(--border);
		}

		.rules tr:last-child {
			border-bottom: 1px solid var(--border);
		}

		.rules td {
			display: block;
			width: auto;
			padding: 0.25rem 0;
			border: 0;
		}
	}
</style>
