/**
 * The title of a page in the browser: what the page shows, then the section
 * that it is in, if any, as in `library/app · Repositories · shelter`. The
 * page of a section gives the name of the section alone.
 */
export function titleOf(what: string, section?: { name: string }): string {
	return [what, ...(section === undefined ? [] : [section.name]), 'shelter'].join(' · ');
}
