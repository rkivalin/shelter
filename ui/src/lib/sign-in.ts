// What the sign-in page says when a sign-in through single sign-on fails.
// shelter sends the browser back to the page with a code in `error` for
// what went wrong, and the page has its own words for each code, so that
// no link to it can show words of its own.

const FAILURES = new Map([
	['no-provider', 'The registry has no single sign-on to sign in with.'],
	['expired', "This sign-in didn't begin in this browser, or it took too long. Try again."],
	['mismatch', 'The identity provider answered another sign-in than this one. Try again.'],
	['refused', 'The identity provider refused the sign-in.'],
	[
		'provider',
		"The identity provider can't be reached or didn't answer as it should. Try again later."
	],
	['no-email', 'The identity provider names no email address for this account.'],
	['disabled', 'The principal of this account is disabled.'],
	[
		'name-taken',
		'Another principal of the registry has the email address of this account as its name: ' +
			'an admin has to delete one of the two.'
	],
	[
		'not-a-name',
		"The email address of this account can't be the name of a principal: it is too long, " +
			'or has a colon, a space at an end or a control character.'
	],
	['read-only', "The registry is read-only for now and can't sign anyone in. Try again later."],
	['failed', 'The registry failed to sign you in. Try again later.']
]);

/**
 * What to tell the user about the failed sign-in through single sign-on
 * that `code` names, or `null` for no code or one that shelter doesn't
 * send.
 */
export function signInFailure(code: string | null): string | null {
	return code === null ? null : (FAILURES.get(code) ?? null);
}
