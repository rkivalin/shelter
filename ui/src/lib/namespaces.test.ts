import { describe, expect, it } from 'vitest';
import { matching, takes } from './namespaces.js';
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

describe('takes', () => {
	it('tells the root namespace, a prefix and a single repository apart', () => {
		const text = (prefix: string) =>
			takes(prefix)
				.map((part) => (typeof part === 'string' ? part : part.name))
				.join('');
		expect(text('')).toMatch(/^Empty: the root namespace/);
		expect(text('team/')).toBe('Takes the repositories whose names begin with team/.');
		expect(text('team/app')).toMatch(/^Takes the repository team\/app alone\./);
	});
});
