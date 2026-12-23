/**
 * The title of a page in the browser: what the page shows, then the section
 * that it is in, if any, as in `library/app · Repositories · shelter`. The
 * page of a section gives the name of the section alone. A page in tabs names
 * the `tab` that shows first, as in `Access · team/ · Namespaces · shelter`,
 * and leaves it out for the tab that it opens with.
 */
export function titleOf(what: string, section?: { name: string }, tab?: { name: string }): string {
	return [tab?.name, what, section?.name, 'shelter']
		.filter((part) => part !== undefined)
		.join(' · ');
}
