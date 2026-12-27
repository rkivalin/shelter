// What the UI says when a manifest is deleted: what goes with it, and what
// stays without it.

import { counted, shortDigest } from './format.js';
import { coded, listed, type Phrase } from './phrase.js';
import type { Manifest } from './types.js';

/** The most tags that the API names of a manifest. */
const NAMED_TAGS = 100;

/**
 * What follows when `manifest` is deleted, in paragraphs, for the question
 * that asks before it: only what applies to this one.
 */
export function afterDeleting({
	tags,
	children,
	referrers,
	indexes
}: Pick<Manifest, 'tags' | 'children' | 'referrers' | 'indexes'>): Phrase[] {
	const others = children.length + referrers.length + indexes.length;
	if (tags.length === 0 && others === 0) {
		return [['No tag names it, and nothing goes with it.']];
	}
	return [
		withTags(tags),
		...withKept(children.length, referrers.length),
		...(indexes.length > 0 ? [withoutIt(indexes)] : [])
	];
}

function withTags(tags: string[]): Phrase {
	const names = listed(tags.map(coded));
	if (tags.length === 0) {
		return ['No tag names it.'];
	}
	if (tags.length >= NAMED_TAGS) {
		return ['Its tags go with it, among them ', ...names, '.'];
	}
	return tags.length === 1
		? ['Its tag ', ...names, ' goes with it.']
		: ['Its tags ', ...names, ' go with it.'];
}

/** What it says of the manifests that this one lists and of those that refer to it, if there are any. */
function withKept(lists: number, referrers: number): Phrase[] {
	if (lists + referrers === 0) {
		return [];
	}
	if (lists + referrers === 1) {
		const which = lists === 1 ? 'it lists' : 'refers to it';
		return [
			[
				`The manifest that ${which} goes too, unless something else keeps it, such as a tag of its own.`
			]
		];
	}
	const which = [
		...(lists > 0 ? ['that it lists'] : []),
		...(referrers > 0 ? ['that refer to it'] : [])
	];
	return [
		[
			`The manifests ${which.join(' and those ')} go too, unless something else keeps them, such as a tag of their own.`
		]
	];
}

function withoutIt(indexes: string[]): Phrase {
	const names = listed(indexes.map((digest) => coded(shortDigest(digest))));
	const [which, through] =
		indexes.length === 1 ? ['index', 'that index'] : ['indexes', 'one of those indexes'];
	return [
		`The ${which} `,
		...names,
		` will still list this manifest, which the repository then doesn't have: a pull through ${through} that needs this manifest fails.`
	];
}

/**
 * How many `tags` and `manifests` went with a manifest or a repository that
 * was deleted, at the end of the sentence that says so, or nothing. `noun` is
 * what one of the manifests is called.
 */
export function wentWith(
	tags: number,
	manifests: number,
	noun: 'manifest' | 'other manifest'
): string {
	const counts = [
		...(tags > 0 ? [counted(tags, 'tag', 'tags')] : []),
		...(manifests > 0 ? [counted(manifests, noun, `${noun}s`)] : [])
	];
	return counts.length === 0 ? '' : `, with ${counts.join(' and ')}`;
}
