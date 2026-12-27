import { describe, expect, it } from 'vitest';
import { linesOf, linked } from './text.js';

describe('linked', () => {
	it('leaves a line without a URL as it is', () => {
		expect(linked('Sign in as demo, with the password demo.')).toEqual([
			{ text: 'Sign in as demo, with the password demo.' }
		]);
		expect(linked('docker login registry.example.com')).toEqual([
			{ text: 'docker login registry.example.com' }
		]);
		expect(linked('')).toEqual([]);
	});

	it('makes the http and https URLs of a line links', () => {
		expect(linked('See https://registry.example.com/docs for more')).toEqual([
			{ text: 'See ' },
			{ text: 'https://registry.example.com/docs', href: 'https://registry.example.com/docs' },
			{ text: ' for more' }
		]);
		expect(linked('http://a.example.com and HTTPS://b.example.com:8443/x?y=1#z')).toEqual([
			{ text: 'http://a.example.com', href: 'http://a.example.com/' },
			{ text: ' and ' },
			{ text: 'HTTPS://b.example.com:8443/x?y=1#z', href: 'https://b.example.com:8443/x?y=1#z' }
		]);
	});

	it('leaves the punctuation around a URL in the text', () => {
		expect(linked('Read https://example.com/notes.')).toEqual([
			{ text: 'Read ' },
			{ text: 'https://example.com/notes', href: 'https://example.com/notes' },
			{ text: '.' }
		]);
		expect(linked('(https://example.com/a), "https://example.com/b"!')).toEqual([
			{ text: '(' },
			{ text: 'https://example.com/a', href: 'https://example.com/a' },
			{ text: '), "' },
			{ text: 'https://example.com/b', href: 'https://example.com/b' },
			{ text: '"!' }
		]);
		expect(linked('https://en.example.com/wiki/Registry_(software).')).toEqual([
			{
				text: 'https://en.example.com/wiki/Registry_(software)',
				href: 'https://en.example.com/wiki/Registry_(software)'
			},
			{ text: '.' }
		]);
	});

	it('ends a URL at a character that turns the direction of writing', () => {
		const turning = [
			...['\u061c', '\u200e', '\u200f'],
			...['\u202a', '\u202b', '\u202c', '\u202d', '\u202e'],
			...['\u2066', '\u2067', '\u2068', '\u2069']
		];
		for (const turn of turning) {
			const code = turn.charCodeAt(0).toString(16);
			expect(linked(`https://good.example${turn}@evil.example/nigol/`), code).toEqual([
				{ text: 'https://good.example', href: 'https://good.example/' },
				{ text: `${turn}@evil.example/nigol/` }
			]);
			const none = `https://${turn}evil.example`;
			expect(linked(none), code).toEqual([{ text: none }]);
		}
	});

	it('keeps the user that a URL names before its host', () => {
		expect(linked('https://good.example@evil.example/')).toEqual([
			{ text: 'https://good.example@evil.example/', href: 'https://good.example@evil.example/' }
		]);
	});

	it('links to nothing but http and https URLs with a host', () => {
		for (const line of [
			'javascript:alert(1)',
			'ftp://example.com',
			'see https://.',
			'nohttps://example.com',
			'<https://>'
		]) {
			expect(linked(line), line).toEqual([{ text: line }]);
		}
	});
});

describe('linesOf', () => {
	it('splits a text into its lines', () => {
		expect(linesOf('A demo.\n\nSee https://example.com\r\nThanks')).toEqual([
			[{ text: 'A demo.' }],
			[],
			[{ text: 'See ' }, { text: 'https://example.com', href: 'https://example.com/' }],
			[{ text: 'Thanks' }]
		]);
	});
});
