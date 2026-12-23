import { error, redirect } from '@sveltejs/kit';
import type { Phrase } from './phrase.js';
import type { FieldError } from './types.js';

/** What the load of who the viewer is depends on, to be run again. */
export const VIEWER = 'shelter:viewer';

/** What a request says that got no answer, or not all of it, in place of the browser's words. */
const UNREACHABLE = "The registry can't be reached. Try again.";

/** A request to the JSON API that failed, with the message it answered. */
export class ApiError extends Error {
	constructor(
		/** The status of the answer, or 0 when none came, or not all of it. */
		readonly status: number,
		message: string,
		/** What is wrong with each field that was sent, where the API says it. */
		readonly errors: readonly FieldError[] = []
	) {
		super(message);
	}
}

/**
 * Sends a request to the JSON API and returns the JSON of the answer, or
 * nothing when it has none. A request that changes something carries the
 * header that shelter asks a browser for, which no other site can make it
 * send. A failure throws an {@link ApiError}, but a request that its caller
 * gave up throws what the browser does.
 */
export async function api<T>(
	fetcher: typeof fetch,
	path: string,
	init: RequestInit = {}
): Promise<T> {
	const method = init.method ?? 'GET';
	const headers = new Headers(init.headers);
	headers.set('Accept', 'application/json');
	if (method !== 'GET' && method !== 'HEAD') {
		headers.set('X-Shelter-CSRF', '1');
	}
	if (typeof init.body === 'string') {
		headers.set('Content-Type', 'application/json');
	}
	const request = { ...init, method, headers, credentials: 'same-origin' } as const;
	const unanswered = (err: unknown): never => {
		throw init.signal?.aborted ? err : new ApiError(0, UNREACHABLE);
	};
	const response = await fetcher(path, request).catch(unanswered);
	if (!response.ok) {
		throw await failure(response);
	}
	if (response.status === 204) {
		return undefined as T;
	}
	return (await response.json().catch(unanswered)) as T;
}

async function failure(response: Response): Promise<ApiError> {
	const { status, statusText } = response;
	try {
		const body: unknown = await response.json();
		if (typeof body === 'object' && body !== null && 'error' in body) {
			const { error, errors } = body as { error: unknown; errors?: FieldError[] };
			if (typeof error === 'string') {
				return new ApiError(status, error, errors);
			}
		}
	} catch {
		// The answer has no message of its own, as one from a proxy.
	}
	return new ApiError(status, statusText || `the request failed with ${status}`);
}

/** How the browsers say that a module of the UI didn't load, and Vite that a stylesheet of one didn't. */
const NOT_LOADED = /dynamically imported module|module script failed|unable to preload css/i;

/**
 * What a page says that failed with `err`, which nothing in it expected. The
 * code of a page loads when it is first gone to, and doesn't come from a
 * registry that is down.
 */
export function failureOf(err: unknown): string {
	if (err instanceof ApiError) {
		return err.message;
	}
	return err instanceof Error && NOT_LOADED.test(err.message)
		? UNREACHABLE
		: 'This page failed to show. Reload it, or try again later.';
}

/**
 * What the form that sent a request says at its field when the answer is
 * the failure `err`, from the texts in `texts` by status. Any other failure
 * isn't about the field, and is thrown again.
 */
export function refusal(err: unknown, texts: Record<number, Phrase>): Phrase {
	const text = err instanceof ApiError ? texts[err.status] : undefined;
	if (text === undefined) {
		throw err;
	}
	return text;
}

/** The path of the sign-in page that leads back to `url` once it is done. */
export function signInPath(url: { pathname: string; search: string }): string {
	const back = url.pathname + url.search;
	return back === '/' ? '/sign-in' : `/sign-in?return_to=${encodeURIComponent(back)}`;
}

/**
 * Whether `path` leads to a page of the UI and to nowhere else, as shelter
 * checks the path it returns to after a sign-in.
 */
export function isLocal(path: string): boolean {
	return (
		path.startsWith('/') &&
		!path.startsWith('//') &&
		!path.includes('\\') &&
		![...path].some((c) => c < ' ' || (c >= '\x7f' && c <= '\x9f'))
	);
}

/**
 * {@link api} for the `load` of a page at `url`: a session that is over
 * sends the browser to sign in again, and any other failure shows as the
 * error of the page.
 */
export async function read<T>(fetcher: typeof fetch, path: string, url: URL): Promise<T> {
	try {
		return await api<T>(fetcher, path);
	} catch (err) {
		if (err instanceof ApiError) {
			if (err.status === 401) {
				redirect(303, signInPath(url));
			}
			error(err.status || 503, err.message);
		}
		throw err;
	}
}
