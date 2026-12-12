import { read } from '#lib/api.js';
import type { Repository, Tags } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, url }) => {
	const sort = url.searchParams.get('sort') === 'name' ? 'name' : 'pushed';
	const base = `/api/v1/repositories/${params.name}`;
	const [repository, tags] = await Promise.all([
		read<Repository>(fetch, base, url),
		read<Tags>(fetch, `${base}/-/tags?sort=${sort}`, url)
	]);
	return { repository, tags, sort };
};
