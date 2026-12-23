import { describe, expect, it } from 'vitest';
import { NAMESPACES, REPOSITORIES } from './sections.js';
import { titleOf } from './title.js';

describe('titleOf', () => {
	it('names the section after what the page shows', () => {
		expect(titleOf('library/app', REPOSITORIES)).toBe('library/app · Repositories · shelter');
		expect(titleOf('Not found', NAMESPACES)).toBe('Not found · Namespaces · shelter');
	});

	it('names what the page shows alone outside a section', () => {
		expect(titleOf('Your tokens')).toBe('Your tokens · shelter');
	});

	it('names a tab before what the page shows', () => {
		expect(titleOf('team/', NAMESPACES, { name: 'Access' })).toBe(
			'Access · team/ · Namespaces · shelter'
		);
	});

	it('names a section once on its own page', () => {
		expect(titleOf(NAMESPACES.name)).toBe('Namespaces · shelter');
	});
});
