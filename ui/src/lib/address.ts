/**
 * The address of the page at `url` with `value` for `name` in its query, or
 * without `name` where `value` is empty. What else the query has stays.
 */
export function addressWith(
	url: Pick<URL, 'pathname' | 'search'>,
	name: string,
	value: string
): string {
	const query = new URLSearchParams(url.search);
	if (value === '') {
		query.delete(name);
	} else {
		query.set(name, value);
	}
	return query.size === 0 ? url.pathname : `${url.pathname}?${query}`;
}
