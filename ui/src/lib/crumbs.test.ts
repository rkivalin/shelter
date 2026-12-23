import { describe, expect, it } from 'vitest';
import { crumbsOf } from './crumbs.js';

describe('crumbsOf', () => {
	it('has a repository under its namespace', () => {
		expect(crumbsOf({ namespace: 'library/', namespace_id: 3 })).toEqual([
			{ name: 'Repositories', href: '/' },
			{ name: 'library/', code: true, href: '/namespaces/3' }
		]);
	});

	it('leads to no namespace that the viewer may not open', () => {
		expect(crumbsOf({ namespace: '', namespace_id: null })[1]).toEqual({
			name: '(root)',
			code: true,
			href: null
		});
	});
});
