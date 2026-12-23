import { tick, type Component } from 'svelte';
import { goto } from '$app/navigation';
import { focusPlace, focusTitle, placeOf, type Place } from './focus.js';
import type { Phrase } from './phrase.js';
import { status } from './status.svelte.js';

/** Where an action leads, if anywhere. */
export interface Next {
	/** The path of the page that it leads to. */
	path?: string;
	/**
	 * Whether Back skips the page that it leaves, as one that the viewer may
	 * not open any more.
	 */
	replace?: boolean;
}

/** What an action did, for the status line, and where it leads. */
export interface Done extends Next {
	said: Phrase;
}

/** A component with a `Dialog.svelte`, and its props. */
interface Opened {
	component: Component<Record<string, unknown>>;
	props: Record<string, unknown>;
	place: Place;
}

class Dialogs {
	/** The dialog that is open. There is one at most. */
	opened = $state.raw<Opened | null>(null);

	/**
	 * Opens the dialog that `component` has, for the press of `control`, which
	 * gets the focus back when it closes. A dialog that opens another in its
	 * place leaves `control` out.
	 */
	open<Props extends object>(
		component: Component<Props>,
		props: Props,
		control?: HTMLElement
	): void {
		const place = control === undefined ? this.opened?.place : placeOf(control);
		if (place === undefined) {
			throw new Error('a dialog is opened by a control');
		}
		this.opened = { component, props, place } as unknown as Opened;
	}

	/** Closes the dialog that is open. */
	async close(): Promise<void> {
		const place = this.opened?.place;
		this.opened = null;
		if (place !== undefined) {
			await focusPlace(place);
		}
	}

	/**
	 * Closes the dialog that is open after its action, goes to the page that
	 * the action leads to, and says what it did. Another page than the one of
	 * the button gets the focus on its title: the one the action leads to, or
	 * the one to sign in at when the action ended the session.
	 */
	async finish({ said, path, replace = false }: Done): Promise<void> {
		if (path !== undefined) {
			await goto(path, { refreshAll: true, replace });
		}
		if (this.opened !== null) {
			await this.close();
		} else {
			await tick();
			focusTitle();
		}
		status.say(said);
	}
}

/** The dialogs of the UI, of which one is open at a time. */
export const dialogs = new Dialogs();
