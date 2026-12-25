<script lang="ts">
  import { home } from "../api/reading.ts";
  import Empty from "../parts/Empty.svelte";
  import { entries } from "../shell/entries.ts";
  import Title from "../shell/Title.svelte";
  import { posts } from "../words/posts.ts";
  import { shell } from "../words/shell.ts";
  import Posts from "./Posts.svelte";
</script>

<Posts first={home} live="published">
  <Title text={shell().home} />
  {#snippet empty()}
    <Empty text={posts().emptyHome}>
      <a href={entries.search}>{shell().search}</a>
    </Empty>
  {/snippet}
</Posts>
