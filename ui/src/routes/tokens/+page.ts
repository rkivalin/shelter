import { redirect } from '@sveltejs/kit';
import { signInPath } from '#lib/api.js';
import { tokensPath } from '#lib/sections.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ parent, url }) => {
	const { viewer } = await parent();
	redirect(307, viewer === null ? signInPath(url) : tokensPath(viewer.id));
};
