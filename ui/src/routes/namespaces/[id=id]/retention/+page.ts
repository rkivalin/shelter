import { read } from '#lib/api.js';
import type { Rules } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, url }) => ({
	rules: await read<Rules>(fetch, `/api/v1/namespaces/${params.id}/retention`, url)
});
