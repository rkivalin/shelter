import type { HandleClientError } from '@sveltejs/kit/hooks';
import { failureOf } from '#lib/api.js';

/** Gives an error that no page expected a sentence of the UI, which the error page shows. */
export const handleError: HandleClientError = ({ kind, error }) => {
	if (kind !== 'unknown') {
		return;
	}
	console.error(error);
	return { message: failureOf(error) };
};
