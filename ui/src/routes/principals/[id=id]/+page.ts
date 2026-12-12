import { read } from '#lib/api.js';
import type { Principal, Tokens } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, parent, url }) => {
	const base = `/api/v1/principals/${params.id}`;
	const [principal, { viewer }] = await Promise.all([read<Principal>(fetch, base, url), parent()]);
	// Only a global admin and the principal itself see its tokens.
	const readsTokens = viewer !== null && (viewer.admin || viewer.id === principal.id);
	const tokens = readsTokens ? await read<Tokens>(fetch, `${base}/tokens`, url) : null;
	return { principal, tokens: tokens?.tokens ?? null };
};
