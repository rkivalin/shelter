<script lang="ts">
	let {
		value,
		label
	}: {
		value: unknown;
		/** What the JSON is, for a screen reader. */
		label: string;
	} = $props();
</script>

<!-- The keyboard scrolls what has the focus. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<pre tabindex="0" role="group" aria-label={label}>{JSON.stringify(value, null, 2)}</pre>
