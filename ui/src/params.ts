import { defineParams } from '@sveltejs/kit/params';

// A component of a repository name, as the Distribution Spec has it. The
// `-` that separates a name from what follows it in a path is none.
const COMPONENT = /^[a-z0-9]+(?:(?:[._]|__|-+)[a-z0-9]+)*$/;

// The id of a namespace, a principal or a token, as the API names them.
const ID = /^[0-9]{1,18}$/;

export const params = defineParams({
	repository: (param) =>
		param.split('/').every((component) => COMPONENT.test(component)) ? param : undefined,
	id: (param) => (ID.test(param) ? param : undefined)
});
