// What the pages of the principals show and say.

import { counted } from './format.js';
import type { Tab } from './namespaces.js';
import { principalPath, tokensPath } from './sections.js';
import type { Principal } from './types.js';

type Viewer = Pick<Principal, 'id' | 'admin'>;

/**
 * The tabs of the page of `principal` for `viewer`, the one that it opens with
 * first. Its tokens are for itself and for a global admin, and its settings for
 * a global admin alone, as no principal changes itself. There are none for a
 * viewer who sees the grants alone.
 */
export function tabsOf({ id }: Pick<Principal, 'id'>, viewer: Viewer | null): Tab[] {
	const self = viewer?.id === id;
	const admin = viewer?.admin === true;
	if (!self && !admin) {
		return [];
	}
	const base = principalPath(id);
	return [
		{ name: 'Grants', href: base },
		{ name: 'Tokens', href: tokensPath(id) },
		...(self ? [] : [{ name: 'Settings', href: `${base}/settings` }])
	];
}

/** How `principal` logs in, for the line under its name. */
export function logsIn({
	kind,
	disabled,
	managed
}: Pick<Principal, 'kind' | 'disabled' | 'managed'>): string {
	if (disabled) {
		return managed
			? 'logs in nowhere until the principals file has it again'
			: 'logs in nowhere until it is enabled';
	}
	if (kind === 'user') {
		return 'signs in through single sign-on';
	}
	return managed ? 'logs in with its password or an access token' : 'logs in with an access token';
}

/**
 * What goes and what stays when a principal with that many `tokens` and
 * `grants` is deleted, for the question that asks before it.
 */
export function afterDeleting(tokens: number, grants: number): string {
	const its = (count: number, one: string) =>
		count === 0 ? [] : [`its ${count === 1 ? one : counted(count, one, `${one}s`)}`];
	const gone = [...its(tokens, 'token'), ...its(grants, 'grant')].join(' and ');
	if (gone === '') {
		return 'It has no token and no grant. What it pushed stays.';
	}
	const are = tokens + grants === 1 ? 'is' : 'are';
	return `${gone[0].toUpperCase()}${gone.slice(1)} ${are} deleted with it, for good. What it pushed stays.`;
}
