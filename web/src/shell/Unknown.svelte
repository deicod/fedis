<script lang="ts">
  import Empty from "../parts/Empty.svelte";
  import { shell } from "../words/shell.ts";
  import Title from "./Title.svelte";
</script>

<Title text={shell().unknown} />
<Empty text={shell().unknownText}><a href="/">{shell().start}</a></Empty>
