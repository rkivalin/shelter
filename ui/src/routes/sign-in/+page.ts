import { isLocal, read } from '#lib/api.js';
import { signInFailure } from '#lib/sign-in.js';
import type { Methods } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, url }) => {
	const methods = await read<Methods>(fetch, '/auth/methods', url);
	const back = url.searchParams.get('return_to') ?? '/';
	return {
		methods,
		returnTo: isLocal(back) ? back : '/',
		failure: signInFailure(url.searchParams.get('error'))
	};
};
