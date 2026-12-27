import { describe, expect, it } from 'vitest';
import { afterDeleting, wentWith } from './manifests.js';
import type { Phrase } from './phrase.js';
import type { Child, Referrer } from './types.js';

const digest = (digit: string) => `sha256:${digit.repeat(64)}`;

const child = { digest: digest('a') } as Child;
const referrer = { digest: digest('b') } as Referrer;

/** The paragraphs that `phrases` make, with the names in backquotes. */
function read(phrases: Phrase[]): string[] {
	return phrases.map((phrase) =>
		phrase.map((part) => (typeof part === 'string' ? part : `\`${part.name}\``)).join('')
	);
}

describe('afterDeleting', () => {
	const alone = { tags: [], children: [], referrers: [], indexes: [] };
	const after = (manifest: Partial<Parameters<typeof afterDeleting>[0]>) =>
		read(afterDeleting({ ...alone, ...manifest }));

	it('names every tag', () => {
		expect(after({ tags: ['v1'] })).toEqual(['Its tag `v1` goes with it.']);
		expect(after({ tags: ['latest', 'v1', 'v1.0'] })).toEqual([
			'Its tags `latest`, `v1` and `v1.0` go with it.'
		]);
	});

	it('does not say that the tags are all when the API may have left some out', () => {
		const tags = Array.from({ length: 100 }, (_, n) => `v${n}`);
		expect(after({ tags })[0]).toMatch(/^Its tags go with it, among them `v0`, .* and `v99`\.$/);
		expect(after({ tags: tags.slice(1) })[0]).toMatch(/^Its tags `v1`, .* and `v99` go with it\.$/);
	});

	it('tells of the manifests that it alone may keep', () => {
		const kept = (children: Child[], referrers: Referrer[]) => after({ children, referrers })[1];
		expect(kept([child], [])).toBe(
			'The manifest that it lists goes too, unless something else keeps it, such as a tag of its own.'
		);
		expect(kept([], [referrer])).toMatch(/^The manifest that refers to it goes too, unless/);
		expect(kept([child, child], [])).toBe(
			'The manifests that it lists go too, unless something else keeps them, such as a tag of their own.'
		);
		expect(kept([], [referrer, referrer])).toMatch(/^The manifests that refer to it go too,/);
		expect(kept([child], [referrer])).toMatch(
			/^The manifests that it lists and those that refer to it go too, unless/
		);
	});

	it('says that nothing goes with it only where nothing else applies', () => {
		expect(after({})).toEqual(['No tag names it, and nothing goes with it.']);
		for (const more of [
			{ children: [child] },
			{ referrers: [referrer] },
			{ indexes: [digest('c')] }
		]) {
			expect(after(more)).toEqual(['No tag names it.', expect.any(String)]);
		}
	});

	it('names the indexes that list it', () => {
		expect(after({ indexes: [digest('c')] })[1]).toBe(
			"The index `sha256:cccccccccccc` will still list this manifest, which the repository then doesn't have: a pull through that index that needs this manifest fails."
		);
		expect(after({ indexes: [digest('c'), digest('d')] })[1]).toBe(
			"The indexes `sha256:cccccccccccc` and `sha256:dddddddddddd` will still list this manifest, which the repository then doesn't have: a pull through one of those indexes that needs this manifest fails."
		);
	});
});

describe('wentWith', () => {
	it('counts what went with a manifest or a repository', () => {
		expect(wentWith(0, 0, 'other manifest')).toBe('');
		expect(wentWith(1, 0, 'other manifest')).toBe(', with 1 tag');
		expect(wentWith(0, 1, 'other manifest')).toBe(', with 1 other manifest');
		expect(wentWith(2, 5, 'other manifest')).toBe(', with 2 tags and 5 other manifests');
		expect(wentWith(2, 1, 'manifest')).toBe(', with 2 tags and 1 manifest');
	});
});
