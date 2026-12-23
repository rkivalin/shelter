import { read } from '#lib/api.js';
import type { Tokens } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, url }) =>
	read<Tokens>(fetch, `/api/v1/principals/${params.id}/tokens`, url);
