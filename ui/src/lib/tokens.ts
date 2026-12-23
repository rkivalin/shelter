// What the UI offers about access tokens: how long a new one lasts, and
// the command that logs in to the registry with one.

/** A lifetime that a new token may have: some days, or no end. */
export interface Lifetime {
	label: string;
	days: number | null;
}

/** The lifetimes that a new token may have, the one offered first among them. */
export const LIFETIMES: readonly Lifetime[] = [
	{ label: '7 days', days: 7 },
	{ label: '30 days', days: 30 },
	{ label: '90 days', days: 90 },
	{ label: '1 year', days: 365 },
	{ label: 'No expiry', days: null }
];

/** The lifetime that the dialog for a new token starts with. */
export const DEFAULT_LIFETIME = 2;

/** When a token created at `now` with a lifetime of `days` expires, or `null` for never. */
export function expiresAt(days: number | null, now: Date = new Date()): string | null {
	return days === null ? null : new Date(now.getTime() + days * 86_400_000).toISOString();
}

/** Whether a token that expires at `at` has expired at `now`. */
export function hasExpired(at: string | null, now: Date = new Date()): boolean {
	return at !== null && new Date(at).getTime() <= now.getTime();
}

/** `text` as one word of a POSIX shell command. */
export function shellWord(text: string): string {
	return /^[A-Za-z0-9@%+=:,./_-]+$/.test(text) ? text : `'${text.replaceAll("'", `'\\''`)}'`;
}

/** The command that logs principal `name` in to the registry at `registry`. */
export function loginCommand(registry: string, name: string): string {
	return `docker login ${shellWord(registry)} --username ${shellWord(name)}`;
}
