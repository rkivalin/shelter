// Where the focus goes when what had it is gone, so that the next press of
// Tab goes on from there and not from the top of the page.

/** Puts the focus on the title of the page. */
export function focusHeading(options?: FocusOptions): void {
	focusOn(document.querySelector('main h1'), options);
}

function focusOn(heading: HTMLElement | null, options?: FocusOptions): void {
	if (heading !== null) {
		heading.tabIndex = -1;
		heading.focus(options);
	}
}
