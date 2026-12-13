import { describe, expect, it } from 'vitest';
import { signInFailure } from './sign-in.js';

const CODES = [
	'no-provider',
	'expired',
	'mismatch',
	'refused',
	'provider',
	'no-email',
	'disabled',
	'name-taken',
	'not-a-name',
	'read-only',
	'failed'
];

describe('signInFailure', () => {
	it('has a sentence of its own for each code that shelter sends', () => {
		const messages = CODES.map(signInFailure);
		for (const message of messages) {
			expect(message).toMatch(/^[A-Z].*\.$/);
		}
		expect(new Set(messages).size).toBe(CODES.length);
		expect(signInFailure('refused')).toBe('The identity provider refused the sign-in.');
	});

	it('says nothing of a code that it does not know', () => {
		for (const code of [null, '', 'Refused', 'toString', '__proto__', 'Your account is gone']) {
			expect(signInFailure(code)).toBeNull();
		}
	});
});
