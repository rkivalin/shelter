import { describe, expect, it } from 'vitest';
import { follows, searchOf, searchPath, textAfter } from './search.js';

const at = (path: string) => new URL(path, 'https://registry.example.com');

describe('searchPath', () => {
	it('sets the search in the address, without the spaces around it', () => {
		expect(searchPath(at('/'), undefined, ' library/app ')).toBe('/?search=library%2Fapp');
		expect(searchPath(at('/?search=app'), undefined, '  ')).toBe('/');
		expect(searchPath(at('/activity?type=pushes&search=a'), undefined, 'app')).toBe(
			'/activity?type=pushes&search=app'
		);
	});

	it('goes on from the address that the browser is on the way to', () => {
		const to = at('/activity?type=pushes');
		expect(searchPath(at('/activity'), to, 'web')).toBe('/activity?type=pushes&search=web');
		expect(searchPath(at('/activity'), at('/namespaces?a=b'), 'web')).toBe('/activity?search=web');
	});
});

describe('searchOf', () => {
	it('reads the search of an address, without the spaces around it', () => {
		expect(searchOf(new URLSearchParams('search=%20app%20'))).toBe('app');
		expect(searchOf(new URLSearchParams('sort=name'))).toBe('');
	});
});

describe('follows', () => {
	const way = (type: string, from: string, to: string) => ({
		type,
		from: { url: at(from) },
		to: { url: at(to) }
	});

	it('lets a search follow what the page itself sets', () => {
		expect(follows(way('goto', '/principals', '/principals?kind=robot'))).toBe(true);
	});

	it('lets a link and another page go first', () => {
		expect(follows(way('link', '/activity', '/activity?type=pushes'))).toBe(false);
		expect(follows(way('goto', '/namespaces', '/namespaces/3'))).toBe(false);
		expect(follows({ ...way('leave', '/', '/'), to: null })).toBe(false);
	});
});

describe('textAfter', () => {
	it('takes the search of the address after a link', () => {
		expect(textAfter('link', '', 'web', false)).toBe('');
		expect(textAfter('popstate', 'app', 'web', false)).toBe('app');
	});

	it('keeps what is typed while the answer was on its way', () => {
		expect(textAfter('goto', 'we', 'web', false)).toBe('web');
		expect(textAfter('link', '', 'web', true)).toBe('web');
	});
});
