<script lang="ts">
  import { Failure } from "../api/failure.ts";
  import { likedPosts, savedPosts } from "../api/reading.ts";
  import Empty from "../parts/Empty.svelte";
  import { entries } from "../shell/entries.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { posts } from "../words/posts.ts";
  import { shell } from "../words/shell.ts";
  import Posts from "./Posts.svelte";

  const api = getApi();
  const { acct: profile } = api.session!.acting!.account;
  const liked = getPlace().address.startsWith(entries.liked);
  const name = liked ? "liked" : "saved";
</script>

<!-- Whoever takes a post off this list can put it back in the same place. -->
<Posts first={liked ? likedPosts : savedPosts} fixed>
  <Title text={shell()[name]} />
  {#snippet empty()}
    <!-- Fedis sends an empty list to members without this right. -->
    <Empty
      text={api.allows("manage_interactions")
        ? posts().none[name](profile)
        : explain(new Failure("denied"), preferences.language, { profile })}
    />
  {/snippet}
</Posts>
