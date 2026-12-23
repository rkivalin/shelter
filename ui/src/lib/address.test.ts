import { describe, expect, it } from 'vitest';
import { addressWith } from './address.js';

describe('addressWith', () => {
	const at = (path: string) => new URL(path, 'https://registry.example.com');

	it('sets what the query has, and keeps the rest of it', () => {
		expect(addressWith(at('/principals'), 'search', 'ci')).toBe('/principals?search=ci');
		expect(addressWith(at('/principals?kind=robot&search=c'), 'search', 'c&i')).toBe(
			'/principals?kind=robot&search=c%26i'
		);
	});

	it('leaves out what is empty', () => {
		expect(addressWith(at('/principals?kind=robot&search=c'), 'search', '')).toBe(
			'/principals?kind=robot'
		);
		expect(addressWith(at('/?search=c'), 'search', '')).toBe('/');
	});
});
