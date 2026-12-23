import { describe, expect, it } from 'vitest';
import {
	administered,
	afterRemoving,
	endsAdmin,
	chosenOf,
	missing,
	namespacePicker,
	principalPicker,
	withGrant,
	withoutGrant,
	withoutGrantIn
} from './grants.js';
import type { Grant, Namespace, Permission, Principal, Visibility } from './types.js';

function principal(id: number, name: string, more: Partial<Principal> = {}): Principal {
	return {
		id,
		name,
		kind: 'robot',
		admin: false,
		disabled: false,
		managed: false,
		created_at: '2026-01-01T00:00:00Z',
		...more
	};
}

function grant(id: number, name: string, ...permissions: Permission[]): Grant {
	return { principal: { id, name, kind: 'robot' }, permissions };
}

describe('principalPicker', () => {
	it('says the kind of each principal and whether it is disabled', () => {
		const { options } = principalPicker([
			principal(1, 'alice@example.com', { kind: 'user' }),
			principal(2, 'old-ci', { disabled: true })
		]);
		expect(options).toEqual([
			{ id: 1, text: 'alice@example.com (user)' },
			{ id: 2, text: 'old-ci (robot, disabled)' }
		]);
	});
});

describe('namespacePicker', () => {
	it('says the visibility of each namespace, and names the root', () => {
		const { options } = namespacePicker([
			{ id: 1, prefix: '', visibility: 'private' },
			{ id: 2, prefix: 'library/', visibility: 'public' }
		]);
		expect(options).toEqual([
			{ id: 1, text: '(root) (private)' },
			{ id: 2, text: 'library/ (public)' }
		]);
	});
});

describe('chosenOf', () => {
	it('finds what was chosen', () => {
		const side = [{ id: 1 }, { id: 2 }];
		expect(chosenOf(side, 2)).toBe(side[1]);
		expect(chosenOf(side, null)).toBeNull();
		expect(chosenOf(side, 3)).toBeNull();
	});

	it('takes what is given without a choice', () => {
		const given = { id: 1 };
		expect(chosenOf(given, null)).toBe(given);
	});
});

describe('missing', () => {
	it('names every field that a new grant needs', () => {
		const picker = principalPicker([principal(1, 'ci')]);
		expect(missing(picker, null, [])).toEqual({
			choice: 'Choose a principal.',
			permissions: 'Choose at least one permission.'
		});
		expect(missing(picker, 1, ['pull'])).toEqual({ choice: null, permissions: null });
		expect(missing(namespacePicker([]), null, ['pull'])).toEqual({
			choice: 'Choose a namespace.',
			permissions: null
		});
	});

	it('leads to the removal of a grant that would be left without a permission', () => {
		expect(missing(null, null, [])).toEqual({
			choice: null,
			permissions: 'A grant has at least one permission. To take them all away, remove the grant.'
		});
		expect(missing(null, null, ['delete'])).toEqual({ choice: null, permissions: null });
	});
});

describe('withoutGrant', () => {
	it('leaves out who has a grant', () => {
		const all = [principal(1, 'ci'), principal(2, 'deploy'), principal(3, 'mirror')];
		expect(withoutGrant(all, [grant(2, 'deploy', 'pull')])).toEqual([all[0], all[2]]);
		expect(withoutGrant(all, [])).toEqual(all);
	});

	it('keeps who is disabled', () => {
		const off = principal(4, 'old-ci', { disabled: true });
		expect(withoutGrant([off], [grant(2, 'deploy', 'pull')])).toEqual([off]);
	});
});

describe('the namespaces that a principal can get a grant in', () => {
	const namespace = (id: number, ...permissions: Permission[]): Namespace => ({
		id,
		prefix: `team-${id}/`,
		visibility: 'private',
		created_at: '2026-01-01T00:00:00Z',
		permissions,
		repositories: 0
	});
	const all = [
		namespace(1, 'pull', 'push', 'delete', 'admin'),
		namespace(2, 'pull', 'push', 'delete'),
		namespace(3, 'pull', 'push', 'delete', 'admin')
	];

	it('are those that the viewer administers', () => {
		expect(administered(all)).toEqual([all[0], all[2]]);
	});

	it('are those where it has none', () => {
		const held = { namespace: all[0], permissions: ['pull' as const] };
		expect(withoutGrantIn(administered(all), [held])).toEqual([all[2]]);
		expect(withoutGrantIn(administered(all), [])).toEqual([all[0], all[2]]);
	});
});

describe('withGrant', () => {
	const grants = [grant(5, 'ci', 'push'), grant(3, 'mirror', 'pull')];

	it('adds a grant by the name of its principal', () => {
		expect(
			withGrant(grants, grant(1, 'deploy', 'pull')).map((each) => each.principal.name)
		).toEqual(['ci', 'deploy', 'mirror']);
	});

	it('takes the place of the grant that the principal had', () => {
		expect(withGrant(grants, grant(5, 'ci', 'admin'))).toEqual([
			grant(5, 'ci', 'admin'),
			grants[1]
		]);
	});
});

describe('endsAdmin', () => {
	it('tells when the viewer took admin from its own grant', () => {
		const lead = { id: 1, admin: false };
		expect(endsAdmin(lead, grant(1, 'lead', 'push'))).toBe(true);
		expect(endsAdmin(lead, grant(1, 'lead', 'admin'))).toBe(false);
		expect(endsAdmin(lead, grant(2, 'ci', 'push'))).toBe(false);
	});

	it('leaves a global admin what it may do', () => {
		expect(endsAdmin({ id: 1, admin: true }, grant(1, 'root', 'pull'))).toBe(false);
	});
});

describe('afterRemoving', () => {
	const lead = { id: 1, admin: false };
	const root = { id: 9, admin: true };

	const words = (
		held: Grant,
		viewer: { id: number; admin: boolean },
		{ admin = false, visibility = 'private' as Visibility } = {}
	) =>
		afterRemoving({ ...held, namespace: { id: 3, prefix: 'team/', visibility } }, admin, viewer)
			.map((part) => (typeof part === 'string' ? part : part.name))
			.join('');

	it('says what the principal may no longer do, and that it can have the grant back', () => {
		expect(words(grant(2, 'ci', 'push'), lead)).toBe(
			'ci may no longer pull or push here. A client that is logged in learns of it within 5 minutes. You can give the grant back.'
		);
		expect(words(grant(2, 'ci', 'push'), root)).toMatch(/^ci may no longer pull or push here/);
	});

	it('says that a viewer can not give itself the grant back', () => {
		expect(words(grant(1, 'lead', 'admin'), lead)).toBe(
			'You may no longer pull, push, delete or administer here, and an admin of the namespace has to give the grant back.'
		);
	});

	it('says who loses nothing', () => {
		expect(words(grant(2, 'ci', 'pull'), lead, { visibility: 'public' })).toMatch(
			/^ci may still pull here, as anyone may/
		);
		expect(words(grant(2, 'bot', 'push'), lead, { admin: true })).toBe(
			'As a global admin, bot may do everything here without it.'
		);
		expect(words(grant(9, 'root', 'push'), root, { admin: true })).toBe(
			'As a global admin you may do everything here without it.'
		);
	});
});
