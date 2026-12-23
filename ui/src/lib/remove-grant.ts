import { api } from './api.js';
import { ask } from './ask.js';
import type { Next } from './dialogs.svelte.js';
import { afterRemoving, type StoredGrant } from './grants.js';
import { named, namespaceNamed } from './phrase.js';
import type { Principal } from './types.js';

/** The removal of a grant. */
export interface Removal {
	grant: StoredGrant;
	/** Whether the principal of the grant is a global admin. */
	admin: boolean;
	viewer: Pick<Principal, 'id' | 'admin'>;
	/** Called once the grant is gone. Gives where this leads, if anywhere. */
	onremoved: () => Next | undefined | Promise<Next | undefined>;
}

/** Asks before a grant is removed, for the press of `button`. */
export function askToRemove(button: HTMLButtonElement, removal: Removal): void {
	const { grant, admin, viewer, onremoved } = removal;
	const { principal, namespace } = grant;
	const who = named(principal.name);
	const where = namespaceNamed(namespace.prefix);
	ask(button, {
		title:
			principal.id === viewer.id
				? ['Remove your own grant in ', where, '?']
				: ['Remove the grant of ', who, ' in ', where, '?'],
		text: [afterRemoving(grant, admin, viewer)],
		action: 'Remove grant',
		async run() {
			const path = `/api/v1/namespaces/${namespace.id}/grants/${principal.id}`;
			await api(fetch, path, { method: 'DELETE' });
			return { said: ['Removed the grant of ', who, ' in ', where], ...(await onremoved()) };
		}
	});
}
