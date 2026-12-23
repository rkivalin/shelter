import Question from './components/Question.svelte';
import { dialogs, type Done } from './dialogs.svelte.js';
import type { Phrase } from './phrase.js';

/** A question that a dialog asks before an action. */
export interface Asked {
	/** What it asks, with the name of what the action is about. */
	title: Phrase;
	/** What follows from the action, in paragraphs. */
	text: (string | Phrase)[];
	/** The name of the action, on the button that runs it. */
	action: string;
	/** Whether the action can't be undone. */
	danger?: boolean;
	/**
	 * Runs the action. What it throws shows in the dialog, which then stays. It
	 * gives `null` when it has opened another dialog in place of this one.
	 */
	run: () => Promise<Done | null>;
}

/** Asks before an action, for the press of `button`. */
export function ask(button: HTMLButtonElement, asked: Asked): void {
	dialogs.open(Question, asked, button);
}
