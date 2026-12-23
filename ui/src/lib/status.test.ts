import { describe, expect, it } from 'vitest';
import { Status } from './status.svelte.js';

describe('Status', () => {
	it('says what the last action did, until another one begins', () => {
		const status = new Status();
		expect(status.said).toBeNull();
		status.say(['Disabled ', { name: 'ci' }]);
		status.say(['Enabled ', { name: 'ci' }]);
		expect(status.said).toEqual(['Enabled ', { name: 'ci' }]);
		status.clear();
		expect(status.said).toBeNull();
	});

	it('forgets it on another page', () => {
		const status = new Status();
		status.say(['Disabled ', { name: 'ci' }]);
		status.leaving();
		status.moved('/principals/6', '/principals');
		expect(status.said).toBeNull();
	});

	it('keeps it where only the search in the address changes', () => {
		const status = new Status();
		status.say(['Signed out']);
		status.moved('/', '/');
		expect(status.said).toEqual(['Signed out']);
	});

	it('keeps what an action says on the page it led to', () => {
		const status = new Status();
		status.leaving();
		status.moved('/namespaces/5', '/namespaces');
		status.say(['Deleted the namespace ', { name: 'team/', code: true }]);
		status.leaving();
		status.moved('/namespaces', '/namespaces');
		expect(status.said).not.toBeNull();
		status.leaving();
		status.moved('/namespaces', '/');
		expect(status.said).toBeNull();
	});

	it('keeps what an action says while another page is on its way', () => {
		const status = new Status();
		status.say(['Signed out']);
		status.leaving();
		status.clear();
		status.say(['Removed the grant of ', { name: 'ci' }]);
		status.moved('/namespaces/5/access', '/activity');
		expect(status.said).toEqual(['Removed the grant of ', { name: 'ci' }]);
		status.leaving();
		status.moved('/activity', '/');
		expect(status.said).toBeNull();
	});
});
