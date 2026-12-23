import { counted } from './format.js';
import { namespaceNamed, type Phrase } from './phrase.js';
import type { Namespace, Visibility } from './types.js';

/** A part of a page with an address of its own, for `Tabs.svelte`. */
export interface Tab {
	name: string;
	href: string;
}

/**
 * The tabs of the page of `namespace`, the one that it opens with first. Only
 * an admin of the namespace gets any: anyone else sees its repositories alone.
 */
export function tabsOf({ id, permissions }: Pick<Namespace, 'id' | 'permissions'>): Tab[] {
	if (!permissions.includes('admin')) {
		return [];
	}
	const base = `/namespaces/${id}`;
	return [
		{ name: 'Repositories', href: base },
		{ name: 'Access', href: `${base}/access` },
		{ name: 'Retention', href: `${base}/retention` },
		{ name: 'Settings', href: `${base}/settings` }
	];
}

/** Those of `namespaces` with the text `search` in the name that the UI gives them, in upper or lower case. */
export function matching(namespaces: readonly Namespace[], search: string): Namespace[] {
	const text = search.trim().toLowerCase();
	return namespaces.filter(({ prefix }) => namespaceNamed(prefix).name.includes(text));
}

/** Which repositories the namespace with `prefix` has, for its page. */
export function takesNow(prefix: string): Phrase {
	if (prefix === '') {
		return ['The repositories that no other namespace takes.'];
	}
	const where = namespaceNamed(prefix);
	return prefix.endsWith('/')
		? ['The repositories whose names begin with ', where, ', unless a longer prefix takes them.']
		: ['The repository ', where, ' alone.'];
}

/** The name of a repository that the namespace with `prefix` takes, for the command of a first push. */
export function exampleIn(prefix: string): string {
	return prefix === '' || prefix.endsWith('/') ? `${prefix}app` : prefix;
}

/** What a namespace with `prefix` takes, for whoever is choosing the prefix. */
export function takes(prefix: string): Phrase {
	if (prefix === '') {
		return ['Empty: the root namespace, which takes every name that no other namespace does.'];
	}
	const where = namespaceNamed(prefix);
	return prefix.endsWith('/')
		? ['Takes the repositories whose names begin with ', where, '.']
		: [
				'Takes the repository ',
				where,
				' alone. End it with a slash to take the repositories under it.'
			];
}

/** `its` things, as in `its repository` or `its 5 repositories`. */
function its(count: number, one: string, many: string): string {
	return `its ${count === 1 ? one : counted(count, one, many)}`;
}

const LEARNS = 'Clients learn of it when they next ask for a registry token, within 5 minutes.';

/**
 * What follows when a namespace with that many `repositories` becomes
 * `visibility`, in paragraphs, for the question that asks before it.
 */
export function afterMaking(visibility: Visibility, repositories: number): string[] {
	const them = its(repositories, 'repository', 'repositories');
	if (visibility === 'private') {
		const from = repositories === 0 ? '' : ` from ${them}`;
		return [
			`Only the principals with a grant here, and global admins, may pull${from} from then on. ${LEARNS}`
		];
	}
	return [
		`Anyone may then pull from ${repositories === 0 ? 'the repositories it gets' : them} without signing in, and sees ${repositories === 1 ? 'it' : 'them'} in the list of repositories.`,
		'You can make it private again. What was pulled until then stays with whoever pulled it.'
	];
}

/** Whether `namespace` can't be deleted, as no other one takes the repositories that it has. */
export function isNeeded({
	repositories,
	outer
}: Pick<Namespace, 'repositories' | 'outer'>): boolean {
	return outer === null && repositories !== null && repositories > 0;
}

/**
 * What to do before the namespace with `prefix`, whose repositories no other
 * one takes, can be deleted, where it has that many `repositories`.
 */
export function beforeDeleting(prefix: string, repositories: number): string {
	const one = repositories === 1;
	if (prefix === '') {
		return one
			? 'Create a namespace that takes it first.'
			: 'Create namespaces that take them first.';
	}
	return `Create a namespace that takes ${one ? 'it' : 'them'} first, such as the root namespace, which has an empty prefix.`;
}

/**
 * What follows when `namespace`, which has that many `grants`, is deleted, in
 * paragraphs, for the question that asks before it. `outerVisibility` is that
 * of the namespace that takes its repositories, or `null` where the page
 * doesn't know it.
 */
export function afterDeleting(
	{ visibility, repositories, outer }: Pick<Namespace, 'visibility' | 'repositories' | 'outer'>,
	grants: number,
	outerVisibility: Visibility | null
): Phrase[] {
	const lost =
		grants === 0
			? 'Its retention rules are'
			: `Its ${grants === 1 ? 'grant' : `${grants} grants`} and its retention rules are`;
	const first: Phrase = [`${lost} deleted for good.`];
	if (!repositories || !outer) {
		return [first, ['It has no repositories.']];
	}
	const [moves, them] =
		repositories === 1 ? ['repository moves', 'it'] : [`${repositories} repositories move`, 'them'];
	const where = namespaceNamed(outer.prefix);
	const second: Phrase = [
		`Its ${moves} to `,
		where,
		`, and the visibility, the grants and the rules there apply to ${them} from then on.`
	];
	if (outerVisibility === null || outerVisibility === visibility) {
		return [first, second];
	}
	return [
		first,
		second,
		outerVisibility === 'public'
			? [
					where,
					` is public: anyone may then pull from ${them} without signing in, and sees ${them} in the list of repositories.`
				]
			: [
					where,
					` is private: only the principals with a grant there, and global admins, may pull from ${them} from then on. ${LEARNS}`
				]
	];
}
