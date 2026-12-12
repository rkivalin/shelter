import { describe, expect, it } from 'vitest';
import { DEFAULT_LIFETIME, LIFETIMES, expiresAt, hasExpired, loginCommand } from './tokens.js';

const NOW = new Date('2026-12-13T10:00:00Z');

describe('expiresAt', () => {
	it('counts the lifetime of a new token from now', () => {
		expect(expiresAt(7, NOW)).toBe('2026-12-20T10:00:00.000Z');
		expect(expiresAt(null, NOW)).toBeNull();
		expect(LIFETIMES[DEFAULT_LIFETIME].days).toBe(90);
	});
});

describe('hasExpired', () => {
	it('tells a token that has expired', () => {
		expect(hasExpired(null, NOW)).toBe(false);
		expect(hasExpired('2026-12-13T10:00:00Z', NOW)).toBe(true);
		expect(hasExpired('2026-12-13T10:00:01Z', NOW)).toBe(false);
	});
});

describe('loginCommand', () => {
	it('logs a principal in to the registry', () => {
		expect(loginCommand('registry.example.com', 'ci')).toBe(
			'docker login registry.example.com --username ci'
		);
		expect(loginCommand('registry.example.com:5000', 'ada@example.com')).toBe(
			'docker login registry.example.com:5000 --username ada@example.com'
		);
	});

	it('quotes a name that the shell would split or expand', () => {
		expect(loginCommand('registry.example.com', 'deploy bot')).toBe(
			"docker login registry.example.com --username 'deploy bot'"
		);
		expect(loginCommand('registry.example.com', "o'neil$x")).toBe(
			`docker login registry.example.com --username 'o'\\''neil$x'`
		);
	});
});
