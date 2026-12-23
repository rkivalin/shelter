import { error } from '@sveltejs/kit';
import { read } from '#lib/api.js';
import type { HeldGrants, Tokens } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, parent, url }) => {
	const base = `/api/v1/principals/${params.id}`;
	// The answer about the tokens also says who may see this page.
	const [{ tokens }, { grants }, { principal, viewer }] = await Promise.all([
		read<Tokens>(fetch, `${base}/tokens`, url),
		read<HeldGrants>(fetch, `${base}/grants`, url),
		parent()
	]);
	if (principal.id === viewer?.id) {
		error(403, "a principal doesn't change itself");
	}
	return { tokens: tokens.length, grants: grants.length };
};
