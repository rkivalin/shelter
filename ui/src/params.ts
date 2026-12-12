import { defineParams } from '@sveltejs/kit/params';

// A component of a repository name, as the Distribution Spec has it. The
// `-` that separates a name from what follows it in a path is none.
const COMPONENT = /^[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*$/;

export const params = defineParams({
	repository: (param) =>
		param.split('/').every((component) => COMPONENT.test(component)) ? param : undefined
});
