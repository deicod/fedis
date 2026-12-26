<script lang="ts">
  import { draftOf, keepDraft, leftBehind } from "../shell/drafts.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { writing as words } from "../words/writing.ts";
  import Unsent from "./Unsent.svelte";

  /** Texts for profiles that this person can no longer act for */
  const api = getApi();
  const read = () =>
    leftBehind(api.session?.profiles.map(({ membership }) => membership) ?? []);
  let left = $state.raw(read());

  function discard(membership: string) {
    const draft = draftOf(membership);
    keepDraft(membership);
    left = read();
    notices.show(words().discarded, () => {
      keepDraft(membership, draft);
      left = read();
    });
  }
</script>

{#each left as { membership, profile, text } (membership)}
  <Unsent
    reason={words().leftBehind(profile)}
    {text}
    ondiscard={() => discard(membership)}
  />
{/each}
