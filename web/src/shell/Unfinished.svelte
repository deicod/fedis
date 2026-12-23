<script lang="ts">
  import Empty from "../parts/Empty.svelte";
  import { shell } from "../words/shell.ts";
  import { entries, type Entry } from "./entries.ts";
  import { getPlace } from "./places.svelte.ts";
  import Title from "./Title.svelte";

  const { address, params } = getPlace();
  const entry = (Object.keys(entries) as Entry[]).find(
    (name) => entries[name] === address,
  );
  const title = $derived(
    entry
      ? shell()[entry]
      : params["name"]
        ? `@${params["name"]}`
        : shell().unfinished,
  );
</script>

<Title text={title} />
<Empty text={shell().unfinishedText} />
