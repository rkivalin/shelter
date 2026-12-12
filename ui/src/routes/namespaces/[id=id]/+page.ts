import { read } from '#lib/api.js';
import type { Grants, Namespace, Principals, Rules } from '#lib/types.js';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ fetch, params, url }) => {
	const base = `/api/v1/namespaces/${params.id}`;
	const namespace = await read<Namespace>(fetch, base, url);
	if (!namespace.permissions.includes('admin')) {
		return { namespace, administered: null };
	}
	const [grants, rules, principals] = await Promise.all([
		read<Grants>(fetch, `${base}/grants`, url),
		read<Rules>(fetch, `${base}/retention`, url),
		read<Principals>(fetch, '/api/v1/principals', url)
	]);
	return {
		namespace,
		administered: { grants: grants.grants, rules, principals: principals.principals }
	};
};
