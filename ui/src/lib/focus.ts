// Where the focus goes when what had it is gone, so that the next press of
// Tab goes on from there and not from the top of the page.

import { tick } from 'svelte';

/** The control that began an action, and the heading of the part of the page that it is in. */
export interface Place {
	control: HTMLElement;
	heading: HTMLElement | null;
}

/** Where `control` is now, for {@link focusPlace} once the action is over. */
export function placeOf(control: HTMLElement): Place {
	return { control, heading: control.closest('section')?.querySelector('h2') ?? null };
}

/**
 * Puts the focus back on the control that began an action, once the page
 * shows what it did, unless something else has taken it. Where the control
 * is gone or disabled, it goes to the heading over it, and without one to
 * the title of the page.
 */
export async function focusPlace({ control, heading }: Place): Promise<void> {
	await tick();
	if (document.activeElement !== null && document.activeElement !== document.body) {
		return;
	}
	if (control.isConnected && !control.matches(':disabled')) {
		control.focus();
	} else if (heading?.isConnected) {
		focusOn(heading);
	} else {
		focusTitle();
	}
}

/**
 * Puts the focus on the first control in `form` that is marked as wrong,
 * once it shows, and brings it into view with its error.
 */
export async function focusWrong(form: HTMLElement): Promise<void> {
	await tick();
	const wrong = form.querySelector<HTMLElement>('[aria-invalid="true"]');
	wrong?.focus({ preventScroll: true });
	wrong?.closest('.field')?.scrollIntoView({ block: 'nearest' });
}

/**
 * Puts the focus on the content of the page, where the next press of Tab
 * goes to its first control. Once the focus leaves it, a click beside the
 * controls doesn't bring it back.
 */
export function focusContent(options?: FocusOptions): void {
	const main = document.querySelector('main');
	if (main !== null) {
		focusOn(main, options);
		main.addEventListener('blur', () => main.removeAttribute('tabindex'), { once: true });
	}
}

/** Puts the focus on the title of the page. */
export function focusTitle(options?: FocusOptions): void {
	const title = document.querySelector<HTMLElement>('main h1');
	if (title !== null) {
		focusOn(title, options);
	}
}

/**
 * Puts the focus on the first heading under the title of the page, or on the
 * title where there is none, without moving the page.
 */
export function focusHeading(): void {
	const heading = document.querySelector<HTMLElement>('main h2');
	if (heading !== null) {
		focusOn(heading, { preventScroll: true });
	} else {
		focusTitle({ preventScroll: true });
	}
}

/** Puts the focus on the first control in `element`, or on `element` where it has none. */
export function focusFirst(element: HTMLElement | undefined): void {
	const control = element?.querySelector<HTMLElement>('a, button, input, select, summary');
	if (control) {
		control.focus();
	} else if (element) {
		focusOn(element);
	}
}

function focusOn(element: HTMLElement, options?: FocusOptions): void {
	element.tabIndex = -1;
	element.focus(options);
}
