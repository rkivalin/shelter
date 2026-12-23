import { read } from '#lib/api.js';
import type { HeldGrants } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, url }) =>
	read<HeldGrants>(fetch, `/api/v1/principals/${params.id}/grants`, url);
