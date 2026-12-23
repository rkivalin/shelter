import { describe, expect, it } from 'vitest';
import { ApiError } from './api.js';
import { refusedCredentials, signInFailure } from './sign-in.js';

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

describe('refusedCredentials', () => {
	it('says of each kind of credentials what may be wrong with them', () => {
		const refused = new ApiError(401, 'the credentials are wrong');
		expect(refusedCredentials('token', refused)).toEqual([
			'This token is wrong, has expired or belongs to a disabled principal.'
		]);
		expect(refusedCredentials('password', refused)).toEqual([
			'The name or the password is wrong, or the principal is disabled. ' +
				'An access token given as the password may have expired.'
		]);
	});

	it('leaves a failure that is not about them to the form', () => {
		for (const err of [
			new ApiError(429, 'too many'),
			new ApiError(503, 'read-only'),
			new Error()
		]) {
			expect(refusedCredentials('token', err)).toBeNull();
		}
	});
});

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
