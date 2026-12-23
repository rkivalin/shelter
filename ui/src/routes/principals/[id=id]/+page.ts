import { read } from '#lib/api.js';
import { administered } from '#lib/grants.js';
import type { HeldGrants, Namespaces } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, url }) => {
	const [{ grants }, { namespaces }] = await Promise.all([
		read<HeldGrants>(fetch, `/api/v1/principals/${params.id}/grants`, url),
		read<Namespaces>(fetch, '/api/v1/namespaces', url)
	]);
	return { grants, administered: administered(namespaces) };
};
