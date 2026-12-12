import { read } from '#lib/api.js';
import type { Repositories } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, url }) => {
	const search = url.searchParams.get('search') ?? '';
	const query = new URLSearchParams(search === '' ? {} : { search });
	const list = await read<Repositories>(fetch, `/api/v1/repositories?${query}`, url);
	return { search, list };
};
