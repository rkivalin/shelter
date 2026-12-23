<script lang="ts">
	import { formatAge, formatTime } from '#lib/format.js';

	let {
		at,
		exact = false
	}: {
		at: string;
		/** Whether it shows the time to the second, and not how long ago that was. */
		exact?: boolean;
	} = $props();
</script>

<time datetime={at} title={exact ? undefined : formatTime(at)}>
	{exact ? formatTime(at) : formatAge(at)}
</time>
