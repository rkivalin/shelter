/** Which repositories a list has. */
export interface RepositoryQuery {
	/** A part of their names, or nothing for all of them. */
	search?: string;
	/** The id of the namespace that they belong to. */
	namespace?: number;
	/** The `next` of the page before. */
	after?: string;
	/** How many a page has at most. */
	limit?: number;
}

/** The path of the JSON API that lists the repositories of `query`. */
export function repositoriesPath(query: RepositoryQuery): string {
	const members = Object.entries(query).filter(([, value]) => value !== undefined && value !== '');
	const search = new URLSearchParams(members.map(([name, value]) => [name, String(value)]));
	return members.length === 0 ? '/api/v1/repositories' : `/api/v1/repositories?${search}`;
}
