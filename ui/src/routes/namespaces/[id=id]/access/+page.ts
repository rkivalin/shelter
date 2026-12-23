import { read } from '#lib/api.js';
import type { Grants, Principals } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, url }) => {
	const [{ grants }, { principals }] = await Promise.all([
		read<Grants>(fetch, `/api/v1/namespaces/${params.id}/grants`, url),
		read<Principals>(fetch, '/api/v1/principals', url)
	]);
	return { grants, principals };
};
