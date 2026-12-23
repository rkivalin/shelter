import { describe, expect, it } from 'vitest';
import { ApiError, api, isLocal, refusal, signInPath } from './api.js';

function answering(status: number, body: string | null, seen: Request[] = []): typeof fetch {
	return async (input, init) => {
		seen.push(new Request(new URL(String(input), 'http://registry.example.com'), init));
		return new Response(body, { status });
	};
}

describe('api', () => {
	it('reads the JSON of an answer', async () => {
		const answer = await api<{ name: string }>(answering(200, '{"name":"ci"}'), '/api/v1/x');
		expect(answer).toEqual({ name: 'ci' });
		expect(await api(answering(204, null), '/auth/session')).toBeUndefined();
	});

	it('sends the header that shelter asks a browser for with every change', async () => {
		const seen: Request[] = [];
		await api(answering(200, '{}', seen), '/api/v1/x');
		await api(answering(204, null, seen), '/auth/session', {
			method: 'POST',
			body: JSON.stringify({ token: 'shelter_x' })
		});
		expect(seen[0].headers.has('X-Shelter-CSRF')).toBe(false);
		expect(seen[1].headers.get('X-Shelter-CSRF')).toBe('1');
		expect(seen[1].headers.get('Content-Type')).toBe('application/json');
	});

	it('throws the message of a failure', async () => {
		const failed = api(answering(404, '{"error":"no such repository"}'), '/api/v1/x');
		await expect(failed).rejects.toEqual(new ApiError(404, 'no such repository'));
		await expect(failed).rejects.toMatchObject({ errors: [] });
		const plain = api(answering(502, '<html>bad gateway</html>'), '/api/v1/x');
		await expect(plain).rejects.toMatchObject({ status: 502 });
	});

	it('keeps what a failure says of each field', async () => {
		const errors = [{ rule: 2, field: 'pattern', message: 'the pattern is wrong' }];
		const body = JSON.stringify({ error: 'rule 2: the pattern is wrong', errors });
		const failed = api(answering(400, body), '/api/v1/x');
		await expect(failed).rejects.toMatchObject({ message: 'rule 2: the pattern is wrong', errors });
	});
});

describe('refusal', () => {
	it('gives the text for the status of a failure', () => {
		expect(refusal(new ApiError(409, 'taken'), { 409: ['Choose another'] })).toEqual([
			'Choose another'
		]);
	});

	it('throws a failure that has no text', () => {
		const readOnly = new ApiError(503, 'read-only');
		expect(() => refusal(readOnly, { 409: ['Choose another'] })).toThrow(readOnly);
		expect(() => refusal(new TypeError('offline'), { 409: [''] })).toThrow('offline');
	});
});

describe('signInPath', () => {
	it('leads back to the page that sent the browser to sign in', () => {
		const url = new URL('http://registry.example.com/repositories/library/app?sort=name');
		expect(signInPath(url)).toBe(
			'/sign-in?return_to=%2Frepositories%2Flibrary%2Fapp%3Fsort%3Dname'
		);
		expect(signInPath(new URL('http://registry.example.com/'))).toBe('/sign-in');
	});

	it('returns to a page of the UI only', () => {
		for (const path of ['/', '/repositories/library/app?sort=name', '/a//b']) {
			expect(isLocal(path), path).toBe(true);
		}
		for (const path of [
			'',
			'x',
			'//example.com',
			'/\\example.com',
			'https://example.com',
			'/a\nb',
			'/a\u0085b'
		]) {
			expect(isLocal(path), path).toBe(false);
		}
	});
});
