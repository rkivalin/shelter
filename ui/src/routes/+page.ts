import { read } from '#lib/api.js';
import { repositoriesPath } from '#lib/repositories.js';
import { searchOf } from '#lib/search.js';
import type { Repositories } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, url }) => {
	const search = searchOf(url.searchParams);
	return { search, list: await read<Repositories>(fetch, repositoriesPath({ search }), url) };
};
