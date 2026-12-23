import { describe, expect, it } from 'vitest';
import { exampleIn, matching, tabsOf, takes, takesNow } from './namespaces.js';
import type { Phrase } from './phrase.js';
import type { Namespace } from './types.js';

function namespace(prefix: string): Namespace {
	return {
		id: 3,
		prefix,
		visibility: 'private',
		created_at: '2026-10-15T07:44:52Z',
		permissions: ['pull', 'push', 'delete', 'admin'],
		repositories: 5
	};
}

function words(phrase: Phrase): string {
	return phrase.map((part) => (typeof part === 'string' ? part : part.name)).join('');
}

describe('matching', () => {
	const found = (search: string) =>
		matching(['', 'team/', 'team/web/', 'tools'].map(namespace), search).map((each) => each.prefix);

	it('finds a part of a prefix, in upper or lower case', () => {
		expect(found(' Team/')).toEqual(['team/', 'team/web/']);
		expect(found('none')).toEqual([]);
		expect(found('')).toHaveLength(4);
	});

	it('finds the root namespace by the name that it shows under', () => {
		expect(found('root')).toEqual(['']);
	});
});

describe('tabsOf', () => {
	it('gives an admin of the namespace four tabs, the repositories first', () => {
		expect(tabsOf(namespace('team/')).map(({ name, href }) => [name, href])).toEqual([
			['Repositories', '/namespaces/3'],
			['Access', '/namespaces/3/access'],
			['Retention', '/namespaces/3/retention'],
			['Settings', '/namespaces/3/settings']
		]);
	});

	it('gives nobody else any', () => {
		expect(tabsOf({ ...namespace('team/'), permissions: ['pull', 'push', 'delete'] })).toEqual([]);
	});
});

describe('takesNow', () => {
	it('tells the root namespace, a prefix and a single repository apart', () => {
		const text = (prefix: string) => words(takesNow(prefix));
		expect(text('')).toBe('The repositories that no other namespace takes.');
		expect(text('team/')).toBe(
			'The repositories whose names begin with team/, unless a longer prefix takes them.'
		);
		expect(text('team/app')).toBe('The repository team/app alone.');
	});
});

describe('exampleIn', () => {
	it('is a repository that the namespace takes', () => {
		expect(['', 'team/', 'team/app'].map(exampleIn)).toEqual(['app', 'team/app', 'team/app']);
	});
});

describe('takes', () => {
	it('tells the root namespace, a prefix and a single repository apart', () => {
		const text = (prefix: string) => words(takes(prefix));
		expect(text('')).toMatch(/^Empty: the root namespace/);
		expect(text('team/')).toBe('Takes the repositories whose names begin with team/.');
		expect(text('team/app')).toMatch(/^Takes the repository team\/app alone\./);
	});
});
