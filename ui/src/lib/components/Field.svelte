<script lang="ts">
	import type { Snippet } from 'svelte';
	import Words from '#lib/components/Words.svelte';
	import type { Phrase } from '#lib/phrase.js';

	/** The attributes that tie a control to its label, its hint and its error. */
	interface Attributes {
		id: string;
		'aria-invalid': 'true' | undefined;
		'aria-describedby': string | undefined;
	}

	const own = $props.id();

	let {
		id = own,
		label,
		spoken = '',
		layout = 'stack',
		wrong = null,
		hint,
		control
	}: {
		/** The id of the control. That of the error is this with `-wrong` after it. */
		id?: string;
		label: string;
		/** What only a screen reader reads after the label, where the label alone doesn't tell which field it is. */
		spoken?: string;
		/**
		 * How the label and the control stand: one over the other, in one line,
		 * or in a cell of a table, whose column has the label as its heading. On
		 * a narrow screen, where no headings show, a cell has its label at its side.
		 */
		layout?: 'stack' | 'line' | 'cell';
		/** What is wrong with what was entered. */
		wrong?: Phrase | null;
		/** What to enter, under the control. */
		hint?: Snippet;
		/** The input or the select, which takes the attributes that it is given. */
		control: Snippet<[Attributes]>;
	} = $props();

	let descriptions = $derived([
		...(hint === undefined ? [] : [`${id}-hint`]),
		...(wrong === null ? [] : [`${id}-wrong`])
	]);
</script>

<div class={['field', layout]}>
	<label for={id}>
		{label}{#if spoken}<span class="offscreen">&nbsp;{spoken}</span>{/if}
	</label>
	{@render control({
		id,
		'aria-invalid': wrong === null ? undefined : 'true',
		'aria-describedby': descriptions.length === 0 ? undefined : descriptions.join(' ')
	})}
	{#if hint}<p class="hint" id={`${id}-hint`}>{@render hint()}</p>{/if}
	{#if wrong !== null}<p class="error" role="alert" id={`${id}-wrong`}>
			<Words phrase={wrong} />
		</p>{/if}
</div>

<style>
	p {
		margin: 0.35rem 0 0;
	}

	.error {
		font-size: 0.93rem;
		overflow-wrap: break-word;
		text-wrap: pretty;
	}

	.line,
	.cell {
		margin: 0;
	}

	.line {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: 0 0.45rem;
	}

	.line > label {
		margin: 0;
		font-weight: 400;
	}

	.line > p {
		flex-basis: 100%;
	}

	@media (min-width: 641px) {
		.cell > label {
			position: fixed;
			top: -100px;
			left: -100px;
			opacity: 0;
		}
	}

	@media (max-width: 640px) {
		.cell {
			display: grid;
			grid-template-columns: 7rem minmax(0, 1fr);
			align-items: baseline;
			gap: 0 0.75rem;
		}

		.cell > label {
			margin: 0;
			font-size: 0.9rem;
			font-weight: 400;
			color: var(--muted);
		}

		.cell > p {
			grid-column: 2;
		}
	}
</style>
