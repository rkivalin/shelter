import { describe, expect, it } from 'vitest';
import { takes } from './namespaces.js';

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
